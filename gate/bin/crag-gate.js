#!/usr/bin/env node

'use strict';

const { run } = require('../src/cli');

const result = run(process.argv.slice(2));

// `start` returns a Gate (long-running); other commands return an exit code.
if (typeof result === 'number') {
  process.exit(result);
}
