// Publishes a new version: node release.mjs 1.0.1 "What changed."
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'

const [version, notes] = process.argv.slice(2)
const stop = (m) => { console.error(m); process.exit(1) }
if (!/^\d+\.\d+\.\d+$/.test(version ?? '') || !notes?.trim()) stop('Use: node release.mjs 1.0.1 "What changed."')
const root = import.meta.dirname, home = os.homedir(), repo = 'Kallaha100/Hindsight', tag = 'v' + version
const target = path.join(home, '.cargo-target', 'hindsight'), key = path.join(home, '.tauri', 'hindsight.key')
const env = {
  ...process.env, CARGO_TARGET_DIR: target, PATH: path.join(home, '.cargo', 'bin') + path.delimiter + process.env.PATH,
  RUSTFLAGS: `--remap-path-prefix=${home}=~`, // keeps this PC's folder names out of the program
  HINDSIGHT_TOOLS: path.join(root, 'tools'), // for the tests that make real clips
  TAURI_SIGNING_PRIVATE_KEY: key, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: '',
}
const run = (cmd, args, cwd = root) => execFileSync(cmd, args, { cwd, env, stdio: 'inherit' })
const read = (cmd, args) => execFileSync(cmd, args, { cwd: root, env }).toString().trim()

if (!fs.existsSync(key)) stop('The signing key is missing: ' + key)
if (!fs.existsSync(path.join(root, 'tools', 'ffmpeg.exe'))) stop('tools/ffmpeg.exe is missing')
for (const f of ['msvcp140', 'vcruntime140', 'vcruntime140_1', 'vcomp140']) if (!fs.existsSync(path.join(root, 'tools', 'runtime', f + '.dll'))) stop(`tools/runtime/${f}.dll is missing`)
if (read('git', ['branch', '--show-current']) !== 'main') stop('Switch to the main branch first')
if (read('git', ['tag', '-l', tag])) stop(tag + ' was already released')

const conf = path.join(root, 'app', 'src-tauri', 'tauri.conf.json')
fs.writeFileSync(conf, fs.readFileSync(conf, 'utf8').replace(/"version": "[^"]+"/, `"version": "${version}"`))
run(process.execPath, ['--test', path.join(root, 'app', 'test', 'editor.test.js')])
run('cargo', ['test', '-p', 'recorder', '-p', 'hindsight'])
run(process.execPath, [path.join(root, 'app', 'node_modules', '@tauri-apps', 'cli', 'tauri.js'), 'build'], path.join(root, 'app'))

const out = path.join(target, 'release', 'bundle', 'nsis'), name = `Hindsight_${version}_x64-setup.exe`, setup = path.join(out, name)
const latest = path.join(out, 'latest.json')
fs.writeFileSync(latest, JSON.stringify({
  version, notes, pub_date: new Date().toISOString(),
  platforms: { 'windows-x86_64': { signature: fs.readFileSync(setup + '.sig', 'utf8').trim(), url: `https://github.com/${repo}/releases/download/${tag}/${name}` } },
}, null, 2))

run('git', ['add', '-A'])
if (read('git', ['status', '--porcelain'])) run('git', ['commit', '-m', `Version ${version}\n\n${notes}`])
run('git', ['tag', tag])
run('git', ['push', 'origin', 'main', tag])
// A draft first, so nobody is offered an update that is only half uploaded.
run('gh', ['release', 'create', tag, setup, latest, '--repo', repo, '--title', 'Hindsight ' + version, '--notes', notes, '--draft'])
run('gh', ['release', 'edit', tag, '--repo', repo, '--draft=false', '--latest'])
console.log(`Released: https://github.com/${repo}/releases/tag/${tag}`)
