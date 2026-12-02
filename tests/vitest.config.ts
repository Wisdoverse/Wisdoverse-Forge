import { defineConfig } from 'vitest/config'
import path from 'node:path'

const isCi = process.env.CI === 'true'

const aliases = {
  '@shared': path.resolve(__dirname, '../shared'),
  '@app': path.resolve(__dirname, '../src/app'),
  '@support': path.resolve(__dirname, 'support'),
}

export default defineConfig({
  resolve: {
    alias: aliases,
  },
  test: {
    root: path.resolve(__dirname, '..'),
    projects: [
      {
        resolve: { alias: aliases },
        test: {
          name: 'unit',
          include: ['tests/unit/**/*.test.ts'],
          exclude: ['tests/unit/app/**/*.test.ts', 'tests/legacy/**/*.test.ts'],
          environment: 'node',
          setupFiles: ['tests/support/setup/test-env.ts'],
          testTimeout: 10_000,
          hookTimeout: 10_000,
          mockReset: true,
          restoreMocks: true,
        },
      },
      {
        resolve: { alias: aliases },
        test: {
          name: 'integration',
          include: ['tests/integration/**/*.test.ts'],
          environment: 'node',
          setupFiles: ['tests/support/setup/global-setup.ts'],
          pool: 'forks',
          testTimeout: 30_000,
          hookTimeout: 15_000,
          mockReset: true,
          restoreMocks: true,
        },
      },
      {
        resolve: { alias: aliases },
        test: {
          name: 'unit-app',
          include: [
            'tests/unit/app/**/*.test.tsx',
            'tests/unit/app/**/*.test.ts',
            'tests/unit/components/**/*.test.tsx',
          ],
          environment: 'jsdom',
          setupFiles: ['tests/support/setup/jest-dom.ts'],
          pool: 'threads',
          testTimeout: 10_000,
          mockReset: true,
          restoreMocks: true,
        },
      },
    ],
    coverage: {
      provider: 'v8',
      include: ['src/app/**/*.{ts,tsx}', 'shared/**/*.{ts,tsx}'],
      exclude: [
        'node_modules',
        'dist',
        '**/*.{test,spec}.{ts,tsx}',
        '**/*.d.{ts,tsx}',
        'tests/**',
        'shared/generated/platform/**',
      ],
      // Keep the #1403 TypeScript floor independent of the component coverage.
      // These values are two points below the full CI coverage run at 77da24d5.
      // Critical files also have per-file floors in scripts/check-critical-coverage.cjs.
      thresholds: {
        '**/*.ts': {
          lines: 71.47,
          branches: 71.78,
          functions: 69.32,
          statements: 70.07,
        },
        // Two points below the component coverage measured at a1e02004 (#1437).
        '**/*.tsx': {
          lines: 77.14,
          branches: 76.82,
          functions: 78.17,
          statements: 75.66,
        },
      },
      reporter: isCi
        ? ['text', 'cobertura', 'json-summary']
        : ['text', 'cobertura', 'json-summary', 'html'],
      reportsDirectory: './coverage',
    },
  },
})
