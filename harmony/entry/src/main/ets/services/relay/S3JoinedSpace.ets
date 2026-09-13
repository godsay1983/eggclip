export interface S3JoinedSpace {
  version: number;
  spaceId: string;
  ownerId: string;
  ownerIdentity: string;
  deviceId: string;
  deviceIdentity: string;
  keyVersion: number;
  keyRef: string;
  invitationId: string;
  requestBinding: string;
  importGeneration: number;
}
export function validateJoinedSpace(value: S3JoinedSpace): void {
  const fields = ['version', 'spaceId', 'ownerId', 'ownerIdentity', 'deviceId', 'deviceIdentity',
    'keyVersion', 'keyRef', 'invitationId', 'requestBinding', 'importGeneration'];
  if (value === null || typeof value !== 'object' || Object.keys(value).length !== fields.length ||
    Object.keys(value).some((key: string) => !fields.includes(key)) || value.version !== 1 ||
    !Number.isInteger(value.keyVersion) || value.keyVersion < 1 || value.keyVersion > 4294967295 ||
    !Number.isInteger(value.importGeneration) || value.importGeneration < 1 || value.importGeneration > 4294967295 ||
    value.ownerId === value.deviceId) throw new Error('storage');
  for (const id of [value.spaceId, value.ownerId, value.deviceId, value.invitationId]) {
    if (typeof id !== 'string' || !/^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/.test(id)) throw new Error('storage');
  }
  for (const key of [value.ownerIdentity, value.deviceIdentity, value.requestBinding]) {
    if (typeof key !== 'string' || !/^[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]$/.test(key)) throw new Error('storage');
  }
  if (typeof value.keyRef !== 'string' || !/^huks:\/\/eggclip\/space-key\/[a-f0-9]{8}-[a-f0-9]{4}-[1-8][a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}\/v1$/.test(value.keyRef)) throw new Error('storage');
}
