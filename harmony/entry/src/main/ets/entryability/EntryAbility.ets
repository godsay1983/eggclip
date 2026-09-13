import { AbilityConstant, ConfigurationConstant, UIAbility, Want } from '@kit.AbilityKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { window } from '@kit.ArkUI';
import { pairingConnectionStore } from '../store/PairingConnectionStore';
import {
  PocConnectionSnapshot,
  pocConnectionStore
} from '../store/PocConnectionStore';
import {
  APP_FOREGROUND_STORAGE_KEY,
  APP_LOCALE_REVISION_STORAGE_KEY
} from '../utils/AppLifecycle';
import { getAppReviewPromptCoordinator } from '../services/review/AppReviewRuntime';
import { S3PollingRuntime } from '../services/sync/S3PollingRuntime';
import { syncModeStore } from '../store/SyncModeStore';
import { syncModeState } from '../services/sync/SyncMode';
import { settingsChangeStore } from '../store/SettingsChangeStore';

const DOMAIN = 0x0000;

export default class EntryAbility extends UIAbility {
  private foreground:boolean=false;
  private readonly modeListener=(_revision:number):void=>{this.applyMode();};
  private applyMode():void {
    this.relayRuntime?.setForeground(this.foreground && syncModeState.isS3());
    pairingConnectionStore.setForeground(this.foreground && syncModeState.isLan());
    if(this.foreground && syncModeState.isLan())pocConnectionStore.startDiscovery();
    else {pocConnectionStore.stopDiscovery();pocConnectionStore.disconnectManualEndpoint();}
  }
  private relayRuntime:S3PollingRuntime|null=null;
  private readonly discoveryListener = (snapshot: PocConnectionSnapshot): void => {
    pairingConnectionStore.updateTrustedDiscoveryCandidates(snapshot.discoveryCandidates);
  };

  onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): void {
    AppStorage.setOrCreate<boolean>(APP_FOREGROUND_STORAGE_KEY, false);
    AppStorage.setOrCreate<number>(APP_LOCALE_REVISION_STORAGE_KEY, 0);
    this.relayRuntime=new S3PollingRuntime(this.context);
    settingsChangeStore.subscribe(this.modeListener);
    syncModeStore.load(this.context).catch(()=>{});
    // Trusted reconnect belongs to the ability lifecycle, not to the Devices
    // tab. Initialize it before the first page is shown and only connect while
    // the application is in the foreground.
    pairingConnectionStore.setForeground(false);
    pairingConnectionStore.initialize(this.context);
    pocConnectionStore.initialize(this.context);
    pocConnectionStore.subscribe(this.discoveryListener);
    try {
      this.context.getApplicationContext().setColorMode(ConfigurationConstant.ColorMode.COLOR_MODE_NOT_SET);
    } catch (err) {
      hilog.error(DOMAIN, 'testTag', 'Failed to set colorMode. Cause: %{public}s', JSON.stringify(err));
    }
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onCreate');
  }

  onDestroy(): void {
    settingsChangeStore.unsubscribe(this.modeListener);
    this.relayRuntime?.dispose();this.relayRuntime=null;
    pocConnectionStore.unsubscribe(this.discoveryListener);
    pocConnectionStore.stopDiscovery();
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onDestroy');
  }

  onWindowStageCreate(windowStage: window.WindowStage): void {
    // Main window is created, set main page for this ability
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onWindowStageCreate');

    windowStage.loadContent('pages/Index', (err) => {
      if (err.code) {
        hilog.error(DOMAIN, 'testTag', 'Failed to load the content. Cause: %{public}s', JSON.stringify(err));
        return;
      }
      hilog.info(DOMAIN, 'testTag', 'Succeeded in loading the content.');
    });
  }

  onWindowStageDestroy(): void {
    // Main window is destroyed, release UI related resources
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onWindowStageDestroy');
  }

  onConfigurationUpdate(): void {
    const currentRevision = AppStorage.get<number>(APP_LOCALE_REVISION_STORAGE_KEY) ?? 0;
    AppStorage.setOrCreate<number>(APP_LOCALE_REVISION_STORAGE_KEY, currentRevision + 1);
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability configuration updated');
  }

  onForeground(): void {
    this.foreground=true;this.applyMode();
    AppStorage.setOrCreate<boolean>(APP_FOREGROUND_STORAGE_KEY, true);
    getAppReviewPromptCoordinator(this.context).recordActiveDay().catch((): void => {
      // Rating metadata must never block foreground connection recovery.
    });
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onForeground');
  }

  onBackground(): void {
    this.foreground=false;
    this.relayRuntime?.setForeground(false);
    pocConnectionStore.stopDiscovery();
    pairingConnectionStore.setForeground(false);
    AppStorage.setOrCreate<boolean>(APP_FOREGROUND_STORAGE_KEY, false);
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onBackground');
  }
}
