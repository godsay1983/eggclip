import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import ts from 'typescript';

// This module has no SDK imports. Execute the actual ArkTS implementation on
// the host against the same JSON consumed by Rust, without copying its logic.
const source = readFileSync('../harmony/entry/src/main/ets/models/S3RelayConfig.ets', 'utf8');
const compiled = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 }
});
const exports: Record<string, unknown> = {};
new Function('exports', compiled.outputText)(exports);
const validate = exports.validateS3RelayConfig as (value: unknown) => string;
const vectors = JSON.parse(readFileSync('../protocol/test-vectors/s3/config.json', 'utf8')) as
  Array<{ name: string; config: unknown; expected: string }>;

describe('Harmony S3 configuration shared vectors (host)', () => {
  for (const vector of vectors) {
    it(vector.name, () => expect(validate(vector.config)).toBe(vector.expected));
  }
});
