#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/../.." && pwd)"
test_root="$(mktemp -d)"
trap 'rm -rf "$test_root"' EXIT
mkdir -p "$test_root"/{bin,home,release,tmp}

cat > "$test_root/bin/curl" <<'CURL'
#!/usr/bin/env bash
set -euo pipefail
touch "$CC_SWITCH_TEST_ROOT/download-attempt"
while [[ "$#" -gt 0 ]]; do
  if [[ "$1" == --output ]]; then
    cp "$CC_SWITCH_TEST_ROOT/release.tar.gz" "$2"
    exit
  fi
  shift
done
exit 2
CURL
printf '#!/bin/sh\nprintf "cc-switch test\\n"\n' > "$test_root/release/cc-switch"
chmod +x "$test_root/bin/curl"
tar -czf "$test_root/release.tar.gz" -C "$test_root/release" cc-switch

run_installer() {
  env HOME="$test_root/home" PATH="$test_root/bin:$PATH" TMPDIR="$test_root/tmp" \
    CC_SWITCH_TEST_ROOT="$test_root" CC_SWITCH_INSTALL_DIR="$test_root/install" \
    CC_SWITCH_FORCE=1 CC_SWITCH_LINUX_LIBC=auto \
    bash "$repo_root/install.sh"
}

# A directory occupies the filename where the executable should be installed.
mkdir -p "$test_root/install/cc-switch"
touch "$test_root/install/cc-switch/keep"
if run_installer > "$test_root/output" 2>&1; then
  cat "$test_root/output"
  echo 'Installer incorrectly succeeded with a directory at the binary path' >&2
  exit 1
fi
grep -q 'not a regular file' "$test_root/output"
test -e "$test_root/install/cc-switch/keep"
test ! -e "$test_root/install/cc-switch/cc-switch.new"
test ! -e "$test_root/download-attempt"

# Ordinary existing executables can still be forcibly replaced.
rm "$test_root/install/cc-switch/keep"
rmdir "$test_root/install/cc-switch"
printf '#!/bin/sh\nprintf "old\\n"\n' > "$test_root/install/cc-switch"
chmod +x "$test_root/install/cc-switch"
run_installer > "$test_root/output" 2>&1
test -e "$test_root/download-attempt"
test "$("$test_root/install/cc-switch")" = 'cc-switch test'
echo 'Installer rejects a directory target and replaces a regular executable'
