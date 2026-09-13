// Access credentials are stored separately and must never be added to this DTO.
export interface S3RelayConfig {
  schemaVersion: number;
  endpoint: string;
  region: string;
  bucket: string;
  prefix: string;
  pathStyle: boolean;
}

export type S3ConfigError = 'ok' | 'version' | 'endpoint' | 'region' | 'bucket' | 'prefix';

export function validateS3RelayConfig(config: S3RelayConfig): S3ConfigError {
  if (config.schemaVersion !== 1) return 'version';
  if (!validS3Endpoint(config.endpoint)) return 'endpoint';
  if (config.region.length === 0 || config.region.length > 64 ||
    /[^A-Za-z0-9-]/.test(config.region)) return 'region';
  if (config.bucket.length < 3 || config.bucket.length > 63 ||
    !/^[a-z0-9][a-z0-9.-]*[a-z0-9]$/.test(config.bucket) || /[^a-z0-9.-]/.test(config.bucket) ||
    config.bucket.includes('..') || config.bucket.includes('.-') || config.bucket.includes('-.') ||
    /^[0-9.]+$/.test(config.bucket)) return 'bucket';
  if (config.prefix.length > 128 || !config.prefix.startsWith('eggclip/') ||
    !config.prefix.endsWith('/')) return 'prefix';
  const segments = config.prefix.substring(0, config.prefix.length - 1).split('/');
  for (const segment of segments) {
    if (segment.length === 0 || /[^A-Za-z0-9_-]/.test(segment)) return 'prefix';
  }
  return 'ok';
}

function validS3Endpoint(value: string): boolean {
  if (value.length > 300 || !value.startsWith('https://')) return false;
  const rest = value.substring(8);
  const authority = rest.endsWith('/') ? rest.substring(0, rest.length - 1) : rest;
  if (/[^A-Za-z0-9.:-]/.test(authority)) return false;
  const parts = authority.split(':');
  if (parts.length > 2) return false;
  if (parts.length === 2) {
    const port = parts[1];
    if (!/^[0-9]{1,5}$/.test(port) || Number(port) < 1 || Number(port) > 65535) return false;
  }
  const host = parts[0];
  if (host.length === 0 || host.length > 253) return false;
  const labels = host.split('.');
  if (/^[0-9.]+$/.test(host)) {
    if (labels.length !== 4) return false;
    for (const octet of labels) {
      if (octet.length === 0 || (octet.length > 1 && octet.startsWith('0')) || Number(octet) > 255) {
        return false;
      }
    }
    return true;
  }
  for (const label of labels) {
    if (label.length === 0 || label.length > 63 ||
      !/^[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?$/.test(label)) return false;
  }
  return true;
}
