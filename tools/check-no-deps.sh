#!/usr/bin/env bash
# Policy checks for the std-only build. Runs on every push and pull request.
set -euo pipefail
cd "$(dirname "$0")/.."

if awk '/^\[dependencies\]/{found=1; next} /^\[/{found=0} found && NF' Cargo.toml | grep -q .; then
    echo "[dependencies] must stay empty" >&2
    exit 1
fi

if grep -R --include='*.rs' -n '#\[allow(' src tests 2>/dev/null; then
    echo "suppression attributes are not allowed; fix the code instead" >&2
    exit 1
fi

if grep -R --include='*.rs' -n '#\[expect(' src tests 2>/dev/null; then
    echo "expectation attributes are not allowed; fix the code instead" >&2
    exit 1
fi

# Every `unsafe` block must live in sys/ or platform/ and carry a SAFETY comment.
if grep -R --include='*.rs' -l 'unsafe' src 2>/dev/null | grep -vE '^src/(sys|platform)/'; then
    echo "unsafe FFI must be isolated in sys/ or platform/" >&2
    exit 1
fi

for file in $(grep -R --include='*.rs' -l 'unsafe {' src 2>/dev/null); do
    blocks=$(grep -c 'unsafe {' "$file")
    safety=$(grep -c 'SAFETY' "$file")
    if [ "$safety" -lt "$blocks" ]; then
        echo "$file: $blocks unsafe blocks but only $safety SAFETY comments" >&2
        exit 1
    fi
done

echo "policy checks passed"
