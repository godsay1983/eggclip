import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
export const listenRelayUpdates=(changed:(status:string)=>void)=>listen<string>('s3-relay-updated',event=>changed(event.payload));
export const listenRelayUploads=(changed:()=>void)=>listen('s3-relay-upload-progress',()=>changed());
export interface RelayReceivedText { id:string;text:string;createdAt:number;deviceId:string; }
export interface RelayManualView { configured:boolean;status:string;pending:number;received:RelayReceivedText[]; }
export const relayManualApi={
  run:(action:'status'|'send'|'sync')=>invoke<RelayManualView>('s3_manual_action',{action}),
  copy:(text:string)=>invoke<void>('write_clipboard_text',{text})
};
