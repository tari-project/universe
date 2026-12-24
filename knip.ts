import type { KnipConfig } from 'knip';

const config: KnipConfig = {
    project: ['src/**/*.{js,ts,tsx}', 'scripts/**/*.{js,ts}'],
    rules: {
        files: 'error',
        dependencies: 'error',
        devDependencies: 'error',
        optionalPeerDependencies: 'error',
        unlisted: 'error',
        binaries: 'error',
        unresolved: 'error',
        exports: 'error',
        nsExports: 'error',
        types: 'error',
        nsTypes: 'error',
        enumMembers: 'error',
        classMembers: 'error',
        duplicates: 'error',
        catalog: 'error',
    },
    // playwright/ is the e2e workspace. vite.config.playwright.ts wires its shims in through path
    // aliases and its vitest config is only run by hand, so knip sees every file there as unused.
    ignore: ['playwright/**'],
    // The root playwright:install script runs the binary from the playwright workspace's @playwright/test.
    ignoreBinaries: ['playwright'],
    // vite.config.ts passes these to Babel by name as strings, which knip doesn't follow.
    ignoreDependencies: ['babel-plugin-styled-components', 'babel-plugin-react-compiler'],
    ignoreExportsUsedInFile: true,
};

export default config;
