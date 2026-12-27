import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { API_ERROR_CODES, isApiErrorCode } from '../src/shared/contracts/errors';

const FIXTURE_PATH = resolve(import.meta.dir, '../src-tauri/tests/fixtures/error-catalog.json');

describe('error catalog contract', () => {
  test('API_ERROR_CODES matches the Rust golden fixture bidirectionally', () => {
    const fixture = JSON.parse(readFileSync(FIXTURE_PATH, 'utf8')) as string[];

    expect<string[]>([...API_ERROR_CODES]).toEqual(fixture);
    expect(new Set(API_ERROR_CODES).size).toBe(API_ERROR_CODES.length);

    for (const code of fixture) {
      expect(isApiErrorCode(code)).toBe(true);
    }
    expect(isApiErrorCode('unknown_code_sentinel')).toBe(false);
    expect(isApiErrorCode(null)).toBe(false);
  });
});
