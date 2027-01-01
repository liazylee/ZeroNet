#!/bin/sh
# Tries the scripts of the package without root and without touching this Mac: a copy of them
# with every path moved into one folder, played programs, and a played launchd.
#   packaging/macos/test.sh
# Runs on a Mac.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
fake=/tmp/meshnet-package-test
data="$fake/Library/Application Support/MeshNet"
plist=$fake/Library/LaunchDaemons/net.meshnet.agent.plist
line='https://mesh.example.org:443#0101010101010101010101010101010101010101010101010101010101010101,public-ca'

# Everything as on a Mac without MeshNet. The steps are written down in `steps`.
begin() {
    echo "== $1"
    rm -rf /tmp/meshnet-package-test
    mkdir -p "$fake/bin" "$fake/scripts" "$fake/Applications" "$fake/Library/LaunchDaemons" \
        "$fake/Library/Logs" "$fake/Library/Application Support" "$fake/usr/local"
    for script in scripts/common.sh scripts/preinstall scripts/postinstall \
        scripts/net.meshnet.agent.plist uninstall.sh; do
        sed "s#/Library/#$fake/Library/#g; s#/Applications/#$fake/Applications/#g
             s#/usr/local/#$fake/usr/local/#g; s#^PATH=#PATH=$fake/bin:#" \
            "$here/$script" >"$fake/scripts/${script##*/}"
    done
    : >"$fake/steps"
    played launchctl 'echo "$1" >>FAKE/steps
        case $1 in
        print) [ -e FAKE/loaded ] ;;
        bootout) rm -f FAKE/loaded ;;
        bootstrap) cp "$3" FAKE/loaded ;;
        esac'
    played stat 'case $3 in
        /dev/console) echo 501 ;;
        *) [ ! -e FAKE/not-of-root ] && echo 0 || echo 501 ;;
        esac'
    for name in chown pkill; do played "$name" 'exit 0'; done
    played id 'echo 0'
    played pkgutil 'echo "forget $2" >>FAKE/steps'
}

played() {
    printf '#!/bin/sh\n%s\n' "$2" | sed "s#FAKE#$fake#g" >"$fake/bin/$1"
    chmod 755 "$fake/bin/$1"
}

# What the Installer does: the first script, the files, the second script. The programs say
# their version, and the second word is what goes wrong.
install_version() {
    (sh "$fake/scripts/preinstall") >"$fake/said" 2>&1 || return 1
    mkdir -p "$data" "$fake/Applications/MeshNet.app"
    programs "$1" "${2-}"
    cp "$fake/scripts/common.sh" "$fake/scripts/uninstall.sh" "$data"
    echo licences >"$data/third-party-licenses.txt"
    COMMAND_LINE_INSTALL=1 sh "$fake/scripts/postinstall" >>"$fake/said" 2>&1
}

programs() {
    problem=${2-}
    # In new files, as the Installer does it.
    rm -f "/tmp/meshnet-package-test/Library/Application Support/MeshNet/meshnet" \
        "/tmp/meshnet-package-test/Library/Application Support/MeshNet/meshnet-agent"
    cat >"$data/meshnet-agent" <<END
#!/bin/sh
# version $1
[ '$problem' != broken ] || exit 1
[ "\$#" != 0 ] || exit 2
[ "\$1" = adopt ] || exit 1
echo adopt >>$fake/steps
echo "\$3 \$4" >"\$2/spaces.json"
END
    cat >"$data/meshnet" <<END
#!/bin/sh
# version $1
echo look >>$fake/steps
[ '$problem' != silent ] || exit 3
# "Not connected" is an answer, too.
[ "\$1" != status ] || exit 4
[ '$problem' != damaged ] || exit 1
[ '$problem' != forgetful ] || { echo '{"space":null}'; exit 0; }
echo '{"space":{"id":"0101010101010101"}}'
END
    chmod 755 "$data/meshnet" "$data/meshnet-agent"
}

# As packaging/macos/install.sh wrote it before there was a package, and running.
old_daemon() {
    mkdir -p "$data/node" "$fake/Library/Logs/MeshNet"
    echo secret >"$data/node/tunnel.key"
    programs old
    cat >"$plist" <<END
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>net.meshnet.agent</string>
    <key>ProgramArguments</key>
    <array>
        <string>$data/meshnet-agent</string>
        <string>connect</string>
        <string>$data/node</string>
        <string>$line</string>
        <string>office-mac</string>
    </array>
    <key>KeepAlive</key>
    <true/>
</dict>
</plist>
END
    cp "$plist" "$fake/loaded"
    cp "$plist" "$fake/old.plist"
}

is() {
    [ "$2" = "$3" ] || {
        printf 'WRONG: %s is\n%s\nin place of\n%s\n' "$1" "$2" "$3" >&2
        cat "$fake/said" >&2
        exit 1
    }
}

steps() {
    # One look or question more or less is no difference.
    grep -v '^print$' "$fake/steps" | uniq | tr '\n' ' '
}

version() {
    sed -n 's/^# version //p' "$data/$1"
}

nothing_left_over() {
    is "what is left over" "$(find "$fake/Library" -name '*.old')" ''
}

begin "a new installation"
install_version new
is "the way" "$(steps)" "enable bootstrap look "
is "what runs" "$(cat "$fake/loaded")" "$(cat "$fake/scripts/net.meshnet.agent.plist")"
is "the command" "$(readlink "$fake/usr/local/bin/meshnet")" "$data/meshnet"
nothing_left_over

begin "from before there was a service: the place in the network stays"
old_daemon
install_version new
is "the way" "$(steps)" "bootout adopt enable bootstrap look "
is "the space" "$(cat "$data/spaces.json")" "$line office-mac"
is "what runs" "$(cat "$fake/loaded")" "$(cat "$fake/scripts/net.meshnet.agent.plist")"
is "the keys" "$(cat "$data/node/tunnel.key")" secret
is "the program" "$(version meshnet-agent)" new
nothing_left_over

begin "a second time: an upgrade, and what somebody did since then stays"
old_daemon
install_version new
echo "another space" >"$data/spaces.json"
: >"$fake/steps"
install_version newer
is "the way" "$(steps)" "bootout enable bootstrap look "
is "the space" "$(cat "$data/spaces.json")" "another space"
is "the program" "$(version meshnet-agent)" newer
nothing_left_over

for how in silent forgetful; do
    begin "the new service is $how: the old one runs again"
    old_daemon
    # So that nobody waits.
    played sleep 'exit 0'
    ! install_version new "$how" || is "the result" good bad
    is "the way" "$(steps)" "bootout adopt enable bootstrap look bootout enable bootstrap "
    is "what runs" "$(cat "$fake/loaded")" "$(cat "$fake/old.plist")"
    is "what will run" "$(cat "$plist")" "$(cat "$fake/old.plist")"
    is "the programs" "$(version meshnet-agent) $(version meshnet)" "old old"
    [ ! -e "$data/spaces.json" ] || is "the space" there gone
    nothing_left_over
done

begin "an upgrade that does not answer keeps the spaces"
install_version new
echo "my spaces" >"$data/spaces.json"
played sleep 'exit 0'
! install_version newer silent || is "the result" good bad
is "the space" "$(cat "$data/spaces.json")" "my spaces"
is "the programs" "$(version meshnet-agent) $(version meshnet)" "new new"
[ -e "$fake/loaded" ] || is "the service" stopped running

begin "a list of spaces that nobody can read is no reason to go back"
install_version new
echo "damaged" >"$data/spaces.json"
install_version newer damaged
is "the program" "$(version meshnet-agent)" newer
is "the list" "$(cat "$data/spaces.json")" damaged

begin "programs that do not start: the old one is never stopped"
old_daemon
! install_version new broken || is "the result" good bad
is "the way" "$(steps)" ""
is "the programs" "$(version meshnet-agent) $(version meshnet)" "old old"
is "what runs" "$(cat "$fake/loaded")" "$(cat "$fake/old.plist")"

begin "a folder of somebody else is not used"
mkdir -p "$data"
touch "$fake/not-of-root"
! install_version new || is "the result" good bad
is "the way" "$(steps)" ""
begin "nor a link that leads elsewhere"
mkdir "$fake/elsewhere"
ln -s "$fake/elsewhere" "$data"
! install_version new || is "the result" good bad
is "what is there" "$(ls "$fake/elsewhere")" ""

begin "another program with the name of our command stays"
mkdir -p "$fake/usr/local/bin"
echo theirs >"$fake/usr/local/bin/meshnet"
install_version new
is "the command" "$(cat "$fake/usr/local/bin/meshnet")" theirs

for option in '' --forget; do
    begin "removing it ${option:-and keeping the keys}"
    old_daemon
    install_version new
    touch "$fake/Library/Logs/MeshNet/agent.log"
    : >"$fake/steps"
    # shellcheck disable=SC2086 # no option is no word
    sh "$data/uninstall.sh" $option >"$fake/said" 2>&1
    is "the way" "$(steps)" "bootout forget net.meshnet.pkg forget net.meshnet.app.pkg "
    left='node node/tunnel.key spaces.json '
    [ -z "$option" ] || left=''
    is "what stays" "$(cd "$data" 2>/dev/null && find . -mindepth 1 | sed 's#^\./##' | sort | tr '\n' ' ')" "$left"
    is "everything else" "$(find "$fake/Applications" "$fake/Library/LaunchDaemons" \
        "$fake/Library/Logs" "$fake/usr/local/bin" -mindepth 1)" ''
done
begin "wrong words"
install_version new
! sh "$data/uninstall.sh" --all >"$fake/said" 2>&1 || is "the result" good bad
[ -e "$fake/loaded" ] || is "the service" stopped running

rm -rf /tmp/meshnet-package-test
echo "everything went as expected"
