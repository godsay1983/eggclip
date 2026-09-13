import { invoke } from '@tauri-apps/api/core';
export interface RelayConfig {
  schemaVersion: number; endpoint: string; region: string; bucket: string; prefix: string; pathStyle: boolean;
}
export interface RelayView {
  generation: number; enabled: boolean; config: RelayConfig | null; credentialsConfigured: boolean;
}
export interface RelayCredentials { accessKey: string; secretKey: string }
export const relayApi = {
  load: () => invoke<RelayView>('load_s3_settings'),
  save: (generation: number, config: RelayConfig, input: RelayCredentials | null, enabled: boolean) =>
    invoke<RelayView>('save_s3_settings', { generation, config, input, enabled }),
  disable: (generation: number) => invoke<RelayView>('disable_s3_settings', { generation }),
  test: (generation: number) => invoke<void>('test_s3_settings', { generation }),
};
