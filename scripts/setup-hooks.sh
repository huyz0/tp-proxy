#!/usr/bin/env sh
# Point git at the tracked hooks. Run once per clone.
set -eu
cd "$(git rev-parse --show-toplevel)"
git config core.hooksPath .githooks
chmod +x .githooks/* scripts/*.sh 2>/dev/null || true
echo "setup-hooks: core.hooksPath is .githooks (pre-commit runs cargo xtask ci)"
