#!/usr/bin/env node
'use strict';

// The npm package is a way to get the crag binary, nothing more. On first run
// this downloads the binary for this machine from the GitHub Release of this
// package's version, checks it against the release's checksums.txt, and puts it
// at ~/.crag/bin, where every installer puts it and where agents are connected
// to it. Then it runs it with your arguments. There is no install script: npm 12 blocks those by
// default, and a download at first run needs nothing from npm.
//
// A binary already at ~/.crag/bin that is this version or newer is used as
// it is: crag keeps itself up to date there (`crag update`). An older one is replaced; a running MCP bridge keeps the old file open,
// so it is renamed aside rather than overwritten.

const http = require('http');
const https = require('https');
const fs = require('fs');
const path = require('path');
const os = require('os');
const crypto = require('crypto');
const { spawnSync, execFileSync } = require('child_process');

const REPO = 'WhitehatD/crag';
const VERSION = require('../package.json').version;
const TAG = `v${VERSION}`;
// A mirror of the releases, laid out as GitHub lays them out.
const RELEASES = process.env.CRAG_RELEASES || `https://github.com/${REPO}/releases`;
// An agent's app that has no console starts this too, and Windows would open a window for each
// program that is started from there.
const QUIET = { windowsHide: true };

const TARGETS = {
  'win32-x64': 'x86_64-pc-windows-msvc',
  'win32-arm64': 'aarch64-pc-windows-msvc',
  'linux-x64': 'x86_64-unknown-linux-musl',
  'linux-arm64': 'aarch64-unknown-linux-musl',
  'linux-arm': 'armv7-unknown-linux-musleabihf',
  'linux-riscv64': 'riscv64gc-unknown-linux-musl',
  'darwin-x64': 'x86_64-apple-darwin',
  'darwin-arm64': 'aarch64-apple-darwin',
  'freebsd-x64': 'x86_64-unknown-freebsd',
};

/** What to download for this machine, or null when nothing is built for it. */
function platform(os, arch, armVersion) {
  // Termux runs the same static program as any other Linux.
  const target = TARGETS[`${os === 'android' ? 'linux' : os}-${arch}`];
  // Node says `arm` of every 32-bit ARM; the program needs version 7.
  if (!target || (arch === 'arm' && Number(armVersion) < 7)) return null;
  const windows = os === 'win32';
  return { target, ext: windows ? 'zip' : 'tar.gz', bin: windows ? 'crag.exe' : 'crag' };
}

function die(msg) {
  process.stderr.write(`\n  crag: ${msg}\n\n`);
  process.exit(1);
}

function say(msg) {
  process.stderr.write(`  ${msg}\n`);
}

function fetch(url, dest) {
  return new Promise((resolve, reject) => {
    (url.startsWith('http:') ? http : https)
      .get(url, { headers: { 'User-Agent': 'crag-npm' } }, (res) => {
        if (res.statusCode >= 300 && res.statusCode < 400 && res.headers.location) {
          res.resume();
          fetch(new URL(res.headers.location, url).href, dest).then(resolve, reject);
          return;
        }
        if (res.statusCode !== 200) {
          res.resume();
          reject(new Error(`HTTP ${res.statusCode} for ${url}`));
          return;
        }
        const file = fs.createWriteStream(dest);
        res.pipe(file);
        file.on('finish', () => file.close(resolve));
        file.on('error', reject);
      })
      .on('error', reject);
  });
}

/** "1.2.3" -> [1, 2, 3]; anything unreadable -> null. */
function parse(v) {
  const m = /(\d+)\.(\d+)\.(\d+)/.exec(v || '');
  return m ? m.slice(1).map(Number) : null;
}

function atLeast(have, want) {
  for (let i = 0; i < 3; i++) {
    if (have[i] !== want[i]) return have[i] > want[i];
  }
  return true;
}

/** The version of the binary at `bin`, or null when it is missing or will not run. */
function installedVersion(bin) {
  if (!fs.existsSync(bin)) return null;
  const r = spawnSync(bin, ['--version'], { ...QUIET, encoding: 'utf8', timeout: 10000 });
  return r.status === 0 ? parse(r.stdout) : null;
}

async function download(plat, dest) {
  const asset = `crag-${TAG}-${plat.target}.${plat.ext}`;
  const base = `${RELEASES}/download/${TAG}`;
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-'));
  try {
    const archive = path.join(tmp, asset);
    say(`downloading crag ${TAG} for ${plat.target}`);
    await fetch(`${base}/${asset}`, archive);
    await fetch(`${base}/checksums.txt`, path.join(tmp, 'checksums.txt'));

    // checksums.txt holds one sha256sum line per release asset:
    // `<sha256>  <asset>`, or `<sha256> *<asset>` from a binary-mode run.
    const line = fs
      .readFileSync(path.join(tmp, 'checksums.txt'), 'utf8')
      .split(/\r?\n/)
      .find((l) => (l.trim().split(/\s+/)[1] || '').replace(/^\*/, '') === asset);
    if (!line) die(`the release's checksums.txt has no line for ${asset}`);
    const expected = line.trim().split(/\s+/)[0];
    const actual = crypto.createHash('sha256').update(fs.readFileSync(archive)).digest('hex');
    if (expected !== actual) die(`checksum mismatch for ${asset}\n  expected ${expected}\n  got      ${actual}`);

    if (plat.ext === 'zip') {
      // By its whole path: Windows looks in the folder this is run in first, which can be
      // a repository somebody just cloned.
      const system = process.env.SystemRoot || 'C:\\Windows';
      const powershell = path.join(system, 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe');
      execFileSync(powershell, [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        `Expand-Archive -LiteralPath '${archive}' -DestinationPath '${tmp}' -Force`,
      ], QUIET);
    } else {
      execFileSync('tar', ['-xzf', archive, '-C', tmp], QUIET);
    }
    const extracted = path.join(tmp, `crag-${TAG}-${plat.target}`, plat.bin);
    if (!fs.existsSync(extracted)) die(`the release archive has no ${plat.bin} in it`);

    fs.mkdirSync(path.dirname(dest), { recursive: true });
    if (fs.existsSync(dest)) {
      try {
        fs.renameSync(dest, `${dest}.old-${Date.now()}`);
      } catch (_) {
        /* the copy below says whether it could be replaced */
      }
    }
    fs.copyFileSync(extracted, dest);
    fs.chmodSync(dest, 0o755);
    say(`installed ${dest}\n`);
    // It keeps the mirror it came from, for its updates.
    spawnSync(dest, ['update', '--installed'], { ...QUIET, stdio: 'ignore', timeout: 30000 });
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

async function main() {
  const plat = platform(process.platform, process.arch, process.config.variables.arm_version);
  if (!plat) {
    die(`there is no prebuilt crag for ${process.platform}-${process.arch}.\n  Build it from source: cargo install --git https://github.com/${REPO} crag`);
  }

  const bin = path.join(os.homedir(), '.crag', 'bin', plat.bin);
  const have = installedVersion(bin);
  if (!have || !atLeast(have, parse(VERSION))) {
    try {
      await download(plat, bin);
    } catch (e) {
      die(`could not download crag ${TAG}: ${e.message}`);
    }
  }

  const r = spawnSync(bin, process.argv.slice(2), { ...QUIET, stdio: 'inherit' });
  if (r.error) die(`could not run ${bin}: ${r.error.message}`);
  process.exit(r.status === null ? 1 : r.status);
}

if (require.main === module) main().catch((e) => die(e.message));
else module.exports = { TARGETS, platform };
