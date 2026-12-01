#!/bin/sh
# Exercise the real launcher's profile selection and SDDM 0.21 command splitting.
set -eu

source_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
fixture=$(mktemp -d /tmp/ps5-wc-session.XXXXXX)
trap 'rm -r -- "$fixture"' 0
cp "$source_dir/start" "$source_dir/install-session" "$fixture/"
mkdir -p "$fixture/rust/target/debug" "$fixture/rust/target/release" "$fixture/state"
for profile in debug release; do
    binary="$fixture/rust/target/$profile/ps5-wc"
    cat > "$binary" <<SCRIPT
#!/bin/sh
[ "\$1" = --build-revision ] || exit 2
printf '%s\\n' '$profile'
SCRIPT
    chmod +x "$binary"
done

test "$("$fixture/start" --build-revision)" = release
printf '%s\n' debug > "$fixture/state/installed-profile"
test "$("$fixture/start" --build-revision)" = debug
printf '%s\n' release > "$fixture/state/installed-profile"
test "$("$fixture/start" --build-revision)" = release

entry=$("$fixture/install-session" --print)
exec_value=$(printf '%s\n' "$entry" | sed -n 's/^Exec=//p')
test "$exec_value" = "$fixture/start --session-picker"

# Substitute the harmless version probe for native startup. Debian 13's
# wrapper expands the same single command-line argument unquoted.
command_line="${exec_value% --session-picker} --build-revision"
test "$(sh -c 'exec $1' sddm "$command_line")" = release
printf '%s\n' 'Session launcher tests passed.'
