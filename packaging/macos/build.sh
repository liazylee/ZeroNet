#!/bin/sh
# Makes target/packages/MeshNet.pkg, from programs that are built already. Runs on a Mac:
#   export MACOSX_DEPLOYMENT_TARGET=13.0
#   cargo build --release --locked -p meshnet-agent -p meshnet-cli -p meshnet-desktop
#   packaging/macos/build.sh <folder with the programs>
# Nothing in it is signed by a known publisher: that needs an account with Apple.
set -eu
[ $# = 1 ] || {
    sed -n 's/^#   //p' "$0" >&2
    exit 2
}
programs=$(CDPATH='' cd -- "$1" && pwd)
cd "$(dirname -- "$0")/../.."
here=packaging/macos
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
for program in meshnet meshnet-agent meshnet-app; do
    [ "$(lipo -archs "$programs/$program")" = arm64 ] || {
        echo "$programs/$program is not for Apple Silicon" >&2
        exit 1
    }
done

rm -rf target/packages/macos
app=target/packages/macos/MeshNet.app
data=target/packages/macos/data
scripts=target/packages/macos/scripts
parts=target/packages/macos/parts
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$data" "$scripts" "$parts"
install -m 755 "$programs/meshnet-app" "$app/Contents/MacOS/MeshNet"
install -m 644 apps/desktop/icon/meshnet.icns "$app/Contents/Resources/MeshNet.icns"
sed "s/VERSION/$version/" "$here/Info.plist" >"$app/Contents/Info.plist"
install -m 755 "$programs/meshnet" "$programs/meshnet-agent" "$here/uninstall.sh" "$data"
install -m 644 "$here/scripts/common.sh" "$data"
python3 packaging/licenses.py aarch64-apple-darwin "$data/third-party-licenses.txt"
# Apple Silicon runs only programs with a signature. This one names nobody.
codesign --force --sign - "$data/meshnet" "$data/meshnet-agent" "$app"

install -m 755 "$here/scripts/preinstall" "$here/scripts/postinstall" "$scripts"
install -m 644 "$here/scripts/common.sh" "$here/scripts/net.meshnet.agent.plist" "$scripts"
# Two parts, so that neither says anything about folders of macOS, such as who may write to
# Applications. The Installer might believe it.
pkgbuild --quiet --root "$data" --scripts "$scripts" --identifier net.meshnet.pkg \
    --version "$version" --install-location '/Library/Application Support/MeshNet' \
    --ownership recommended "$parts/MeshNet-programs.pkg"
pkgbuild --quiet --component "$app" --identifier net.meshnet.app.pkg --version "$version" \
    --install-location /Applications target/packages/macos/movable.pkg
# "Relocate" lets the Installer look for the app elsewhere, and update a copy that it finds
# there in place of the one in Applications.
pkgutil --expand target/packages/macos/movable.pkg target/packages/macos/app-part
sed -i '' '/<relocate>/,/<\/relocate>/d' target/packages/macos/app-part/PackageInfo
pkgutil --flatten target/packages/macos/app-part "$parts/MeshNet-app.pkg"
sed "s/VERSION/$version/" "$here/distribution.xml" >target/packages/macos/distribution.xml
productbuild --quiet --distribution target/packages/macos/distribution.xml \
    --resources "$here/resources" --package-path "$parts" target/packages/MeshNet.pkg
echo target/packages/MeshNet.pkg
