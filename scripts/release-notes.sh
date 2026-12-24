#!/usr/bin/env bash
# The notes for a release: which file to take, then its part of CHANGELOG.md.
#   scripts/release-notes.sh 1.0.0
set -euo pipefail
cd "$(dirname "$0")/.."

changes=$(awk -v v="$1" '/^## /{on = ($2 == v); next} on' CHANGELOG.md)
[ -n "${changes//[[:space:]]/}" ] || { echo "CHANGELOG.md has nothing on $1" >&2; exit 1; }
cat <<NOTES
## Which file?

| | Intel or AMD | ARM |
|---|---|---|
| **Flatpak**, for any distribution | \`Wirespan-x86_64.flatpak\` | \`Wirespan-aarch64.flatpak\` |
| **RPM**, for Fedora 44 or newer | \`Wirespan-x86_64.rpm\` | \`Wirespan-aarch64.rpm\` |
| **DEB**, for Ubuntu 26.04, Debian 13 or newer | \`Wirespan-x86_64.deb\` | \`Wirespan-aarch64.deb\` |
| **Arch** package | \`Wirespan-x86_64.pkg.tar.zst\` | \`Wirespan-aarch64.pkg.tar.zst\` |
| **Archive**, for any other Linux | \`Wirespan-x86_64.tar.gz\` | \`Wirespan-aarch64.tar.gz\` |
| **Windows 11**, installer | \`Wirespan-x86_64-setup.exe\` | \`Wirespan-aarch64-setup.exe\` |
| **Windows 11**, portable | \`Wirespan-x86_64-portable.exe\` | \`Wirespan-aarch64-portable.exe\` |

Not sure which processor you have? On Linux, \`uname -m\` prints the name in the
file. On Windows, look in Settings > System > About, under System type.
The [README](https://github.com/user236404/Wirespan/blob/v$1/README.md#install) has the steps for each.

## What's in it
NOTES
# Links in the changelog are relative to the repository.
sed "s|](docs/|](https://github.com/user236404/Wirespan/blob/v$1/docs/|g" <<< "$changes"
