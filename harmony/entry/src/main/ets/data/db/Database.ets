import { common } from '@kit.AbilityKit';
import { relationalStore } from '@kit.ArkData';
import { STORE_CONFIG } from './DbConstants';
import { MigrationRunner } from './MigrationRunner';

let cachedStore: relationalStore.RdbStore | null = null;
let openingStore: Promise<relationalStore.RdbStore> | null = null;
let cacheGeneration: number = 0;

export class Database {
  static async getStore(context: common.Context): Promise<relationalStore.RdbStore> {
    if (cachedStore !== null) {
      return cachedStore;
    }
    if (openingStore !== null) {
      return openingStore;
    }
    const opening = Database.openStore(context, cacheGeneration);
    openingStore = opening;
    try {
      return await opening;
    } finally {
      // Share both success and failure with all startup callers. A later call may retry a failed open.
      if (openingStore === opening) openingStore = null;
    }
  }

  private static async openStore(context: common.Context, generation: number): Promise<relationalStore.RdbStore> {
    const store = await relationalStore.getRdbStore(context, STORE_CONFIG);
    await new MigrationRunner().migrate(store);
    if (generation !== cacheGeneration) throw new Error('RDB initialization invalidated');
    cachedStore = store;
    return store;
  }

  static resetCacheForTest(): void {
    cacheGeneration++;
    cachedStore = null;
    openingStore = null;
  }
}
