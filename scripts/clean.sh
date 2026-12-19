#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/a.sh"

(cd src-tauri && cargo clean)
