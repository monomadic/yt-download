#!/bin/zsh
set -eu
setopt pipefail

# Edit these for the host app. Run from the repository root.
name="yt-download"
bin=yt-download-ui
identifier=app.ytdownload.desktop
version=0.1.0
icon=target/release/AppIcon.icns
custom_icon=0

install_app=0
launch=0
for arg in "$@"; do
    case $arg in
        --install) install_app=1 ;;
        --open) launch=1 ;;
        --plain) custom_icon=0 ;;
        -h|--help) echo 'cargo bundle [--install] [--open] [--plain]'; exit 0 ;;
        *) echo "Unknown argument: $arg" >&2; exit 2 ;;
    esac
done

out="$PWD/target/release"
dest=${APP_INSTALL_DIR:-/Applications}
fail() { print -u2 -r -- "$1"; exit 1; }
check_target() {
    local app="$1"
    [[ ! -e "$app" && ! -L "$app" ]] && return 0
    [[ -d "$app" && ! -L "$app" &&
       "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist" 2>/dev/null)" == "$identifier" ]] ||
        fail "Refusing to replace $app"
    /usr/bin/osascript -l JavaScript tools/app/check-running.js "$app"
}

mkdir -p "$out"
if (( install_app )); then
    [[ "$dest" == /* && -d "$dest" && "${dest:A}" != "${out:A}" ]] ||
        fail "Use a separate absolute install directory"
    dest=${dest:A}
    check_target "$dest/$name.app"
fi
check_target "$out/$name.app"
cargo build --locked --release --features ui --target-dir target --bin "$bin"

stage=""
cleanup() {
    if [[ -n "$stage" && -d "$stage" ]]; then
        if [[ -e "$stage/previous.app" ]]; then
            print -u2 "Previous app retained at $stage/previous.app"
        else
            rm -rf -- "$stage"
        fi
    fi
}
trap cleanup EXIT
publish() {
    local final="$1/$name.app"
    check_target "$final"
    if [[ -d "$final" ]]; then mv "$final" "$stage/previous.app"; fi
    if ! mv "$stage/$name.app" "$final"; then
        if [[ -d "$stage/previous.app" ]]; then mv "$stage/previous.app" "$final"; fi
        fail "Could not publish $final"
    fi
    rm -rf -- "$stage"
    stage=""
    print -r -- "Ready: $final"
}

stage=$(mktemp -d "$out/.bundle.XXXXXXXX")
contents="$stage/$name.app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
install -m 755 "$out/$bin" "$contents/MacOS/$bin"
iconset="$stage/AppIcon.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
    rsvg-convert -w "$size" assets/AppIcon.svg -o "$iconset/icon_${size}x${size}.png"
    rsvg-convert -w "$((size*2))" assets/AppIcon.svg -o "$iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns "$iconset" -o "$icon"
cp "$icon" "$contents/Resources/AppIcon.icns"
plist="$contents/Info.plist"
plutil -create xml1 "$plist"
plutil -insert CFBundlePackageType -string APPL "$plist"
plutil -insert CFBundleName -string "$name" "$plist"
plutil -insert CFBundleIdentifier -string "$identifier" "$plist"
plutil -insert CFBundleExecutable -string "$bin" "$plist"
plutil -insert CFBundleVersion -string "$version" "$plist"
plutil -insert CFBundleShortVersionString -string "$version" "$plist"
plutil -insert CFBundleIconFile -string AppIcon.icns "$plist"
# Finder does not inherit the user's interactive shell search path.
plutil -insert LSEnvironment -dictionary "$plist"
plutil -insert LSEnvironment.PATH -string "$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin" "$plist"
plutil -lint "$plist"
codesign --force --sign - "$stage/$name.app"
codesign --verify --strict "$stage/$name.app"
publish "$out"
app="$out/$name.app"

if (( install_app )); then
    stage=$(mktemp -d "$dest/.bundle.XXXXXXXX")
    copy="$stage/$name.app"
    ditto "$app" "$copy"
    codesign --verify --strict "$copy"
    if (( custom_icon )); then
        /usr/bin/osascript -l JavaScript tools/app/icon.js "$copy"
        codesign --verify "$copy"
    fi
    publish "$dest"
    app="$dest/$name.app"
fi
if (( launch )); then open "$app"; fi
