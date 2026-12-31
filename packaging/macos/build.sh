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
app=target/packages/macos/files/Applications/MeshNet.app
data='target/packages/macos/files/Library/Application Support/MeshNet'
scripts=target/packages/macos/scripts
parts=target/packages/macos/parts
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$data" "$scripts" "$parts"
install -m 755 "$programs/meshnet-app" "$app/Contents/MacOS/MeshNet"
install -m 644 apps/desktop/icon/meshnet.icns "$app/Contents/Resources/MeshNet.icns"
sed "s/VERSION/$version/" "$here/Info.plist" >"$app/Contents/Info.plist"
install -m 755 "$programs/meshnet" "$programs/meshnet-agent" "$here/uninstall.sh" "$data"
install -m 644 "$here/scripts/common.sh" "$data"
# Apple Silicon runs only programs with a signature. This one names nobody.
codesign --force --sign - "$data/meshnet" "$data/meshnet-agent" "$app"

install -m 755 "$here/scripts/preinstall" "$here/scripts/postinstall" "$scripts"
install -m 644 "$here/scripts/common.sh" "$here/scripts/net.meshnet.agent.plist" "$scripts"
pkgbuild --quiet --root target/packages/macos/files --component-plist "$here/parts.plist" \
    --scripts "$scripts" --identifier net.meshnet.pkg --version "$version" \
    --install-location / --ownership recommended "$parts/MeshNet-programs.pkg"
sed "s/VERSION/$version/" "$here/distribution.xml" >target/packages/macos/distribution.xml
productbuild --quiet --distribution target/packages/macos/distribution.xml \
    --resources "$here/resources" --package-path "$parts" target/packages/MeshNet.pkg
echo target/packages/MeshNet.pkg
