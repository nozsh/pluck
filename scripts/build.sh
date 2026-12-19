#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/a.sh"

cargo tauri build --no-bundle
