#!/usr/bin/env bash
set -euo pipefail
hdiutil create -volname Jojal -srcfolder "$1" -ov "$2"
