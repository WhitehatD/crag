#!/usr/bin/env node
'use strict';

// Postinstall: download the platform binary this release actually built,
// verify it, extract it. Zero npm dependencies -- extraction shells out to
// the OS's own archive tool (tar on macOS/Linux, PowerShell's
// Expand-Archive on Windows) rather than pulling in an unzip/tar library,
// matching the same "zero dependencies" the old CLI's badge claimed. This
// package's version field is the release tag (without the leading `v`) --
// it must be bumped in lockstep with the Cargo workspace version, the same
// "one product, one version" discipline crag already applies to its own
// crates. There is no automation for that yet; bump both by hand until
// there is.

const https = require('https');
const fs = require('fs');
const path = require('path');
const os = require('os');
const crypto = require('crypto');
const { execFileSync } = require('child_process');

const REPO = 'WhitehatD/crag';
const VERSION = require('./package.json').version;
const TAG = `v${VERSION}`;

// Only the targets .github/workflows/release.yml actually builds. Anything
// else fails postinstall loudly -- a package with no binary inside it is a
// worse failure mode than an install that stops and says why.
const TARGETS = {
  'win32-x64': { target: 'x86_64-pc-windows-msvc', ext: 'zip', bin: 'crag.exe' },
  'linux-x64': { target: 'x86_64-unknown-linux-gnu', ext: 'tar.gz', bin: 'crag' },
  'darwin-x64': { target: 'x86_64-apple-darwin', ext: 'tar.gz', bin: 'crag' },
  'darwin-arm64': { target: 'aarch64-apple-darwin', ext: 'tar.gz', bin: 'crag' },
};

function platformKey() {
  return `${process.platform}-${process.arch}`;
}

function die(msg) {
  console.error(`\n  crag postinstall failed: ${msg}\n`);
  process.exit(1);
}

function fetch(url, dest) {
  return new Promise((resolve, reject) => {
    const file = fs.createWriteStream(dest);
    https
      .get(url, { headers: { 'User-Agent': 'crag-npm-installer' } }, (res) => {
        if (res.statusCode >= 300 && res.statusCode < 400 && res.headers.location) {
          file.close();
          fs.unlinkSync(dest);
          fetch(res.headers.location, dest).then(resolve, reject);
          return;
        }
        if (res.statusCode !== 200) {
          reject(new Error(`HTTP ${res.statusCode} for ${url}`));
          return;
        }
        res.pipe(file);
        file.on('finish', () => file.close(resolve));
      })
      .on('error', reject);
  });
}

async function main() {
  const key = platformKey();
  const plat = TARGETS[key];
  if (!plat) {
    die(
      `no prebuilt binary for ${key}.\n` +
        `  build from source instead: cargo install --git https://github.com/${REPO} crag`
    );
  }

  const asset = `crag-${TAG}-${plat.target}.${plat.ext}`;
  const base = `https://github.com/${REPO}/releases/download/${TAG}`;
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'crag-install-'));
  const archivePath = path.join(tmp, asset);

  console.log(`  crag ${TAG} (${plat.target})`);
  console.log(`  downloading ${asset}`);
  try {
    await fetch(`${base}/${asset}`, archivePath);
  } catch (e) {
    die(`download failed: ${base}/${asset}\n  ${e.message}`);
  }

  // Verify before trusting. Absent checksum is reported, not silently
  // skipped, same as install.sh/install.ps1.
  const shaPath = `${archivePath}.sha256`;
  try {
    await fetch(`${base}/${asset}.sha256`, shaPath);
    const expected = fs.readFileSync(shaPath, 'utf8').trim().split(/\s+/)[0];
    const actual = crypto.createHash('sha256').update(fs.readFileSync(archivePath)).digest('hex');
    if (expected !== actual) {
      die(`checksum mismatch\n  expected ${expected}\n  actual   ${actual}`);
    }
    console.log('  checksum ok');
  } catch (e) {
    console.log(`  no published checksum for this asset -- skipping verification (${e.message})`);
  }

  console.log('  extracting');
  try {
    if (plat.ext === 'zip') {
      execFileSync('powershell', [
        '-NoProfile',
        '-Command',
        `Expand-Archive -Path '${archivePath}' -DestinationPath '${tmp}' -Force`,
      ]);
    } else {
      execFileSync('tar', ['-xzf', archivePath, '-C', tmp]);
    }
  } catch (e) {
    die(`extraction failed: ${e.message}`);
  }

  const extractedBin = path.join(tmp, `crag-${TAG}-${plat.target}`, plat.bin);
  if (!fs.existsSync(extractedBin)) {
    die(`archive did not contain the expected binary at ${extractedBin}`);
  }

  const outDir = path.join(__dirname, 'crag-bin');
  fs.mkdirSync(outDir, { recursive: true });
  const outBin = path.join(outDir, plat.bin);
  fs.copyFileSync(extractedBin, outBin);
  fs.chmodSync(outBin, 0o755);
  fs.rmSync(tmp, { recursive: true, force: true });

  console.log(`  installed ${outBin}\n`);

  // Agents are registered against a path that must outlive this package (an
  // npm update replaces node_modules), so the binary that gets set up is
  // the one in ~/.crag/bin, where every installer puts it.
  if (process.env.CRAG_NO_INIT || process.env.CI || process.env.npm_config_global !== 'true') {
    console.log('  next: crag init');
    return;
  }
  const home = path.join(os.homedir(), '.crag', 'bin');
  fs.mkdirSync(home, { recursive: true });
  const stable = path.join(home, plat.bin);
  if (fs.existsSync(stable)) {
    // A running daemon holds the old file open: rename it aside, never
    // overwrite it in place.
    try {
      fs.renameSync(stable, `${stable}.old-${Date.now()}`);
    } catch (_) {
      /* not running, or not ours to move: the copy below says so */
    }
  }
  fs.copyFileSync(outBin, stable);
  fs.chmodSync(stable, 0o755);
  try {
    execFileSync(stable, ['init'], { stdio: 'inherit' });
  } catch (e) {
    console.log(`  crag init did not finish (${e.message}); run: crag init`);
  }
}

main().catch((e) => die(e.message));
