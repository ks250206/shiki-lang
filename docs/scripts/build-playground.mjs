import { execFileSync } from 'node:child_process'
import { copyFileSync } from 'node:fs'
import { join } from 'node:path'

const cwd = new URL('../../', import.meta.url)
const target = 'wasm32-wasip1'
const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--format-version', '1', '--no-deps'], {cwd}))
execFileSync('cargo', ['build', '--locked', '--release', '--target', target, '-p', 'shiki-cli', '--bin', 'shiki'], {
  cwd, stdio: 'inherit',
  env: {
    ...process.env,
    // Apply size and cross-crate optimization to the browser CLI alone.
    CARGO_PROFILE_RELEASE_OPT_LEVEL: 'z',
    CARGO_PROFILE_RELEASE_LTO: 'fat',
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS: '1',
    CARGO_TARGET_WASM32_WASIP1_RUSTFLAGS: '-C link-arg=--max-memory=67108864 -C link-arg=-zstack-size=8388608 -C strip=symbols',
  },
})
copyFileSync(join(metadata.target_directory, target, 'release/shiki.wasm'), new URL('../public/shiki.wasm', import.meta.url))
