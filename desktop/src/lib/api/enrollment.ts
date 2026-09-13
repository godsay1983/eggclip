import { invoke } from '@tauri-apps/api/core';
export interface EnrollmentView { phase: string; code: string; expiresAt: number }
export interface InvitationQr { images:string[];expiresAt:number }
export const loadInvitationQr=()=>invoke<InvitationQr>('s3_invitation_qr');
export type EnrollmentAction = 'create' | 'copy' | 'join' | 'confirm' | 'poll' | 'cancel' | 'status';
export const enrollmentApi = (action: EnrollmentAction, input?: string) =>
  invoke<EnrollmentView>('s3_enrollment_action', { action, input: input ?? null });
