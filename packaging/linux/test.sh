#!/bin/sh
# Tries install.sh without root and without touching this computer: a copy with every path moved
# into one folder, played programs and a played systemd. Every installation is cut off once at
# each of its steps, by Ctrl-C and by a power cut.
#   packaging/linux/test.sh
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
base=$(mktemp -d /tmp/meshnet-install-test.XXXXXX)
trap 'rm -r "${base:?}"' EXIT
fake=$base/computer
aside=$base/aside
bin=$fake/usr/local/bin
state=$fake/var/lib/meshnet-agent
unit=$fake/etc/systemd/system/meshnet-agent.service
before=$bin/.meshnet-before

played() {
    printf '#!/bin/sh\n%s\n' "$2" | sed "s#FAKE#$fake#g" >"$fake/bin/$1"
    chmod 755 "$fake/bin/$1"
}

# A step of the installation. The file `hit` has a number, a signal, and whether it comes before
# or after that step.
step='count=$(($(cat FAKE/count) + 1)); echo "$count" >FAKE/count
strike() {
    read -r at signal when <FAKE/hit || return 0
    [ "$at" = "$count" ] && [ "$when" = "$1" ] || return 0
    : >FAKE/hit
    kill -s "$signal" "$(cat FAKE/pid)"
    # Ctrl-C reaches every program in the terminal, except those that were started to ignore it.
    kill -s "$signal" "$$"
}
strike before
'

begin() {
    [ ! -e "$fake" ] || /bin/rm -r "${fake:?}"
    mkdir -p "$fake/bin" "$fake/run/systemd/system" "$fake/etc/systemd/system" "$bin" \
        "${state%/*}" "$fake/package"
    for name in cp mv rm mkdir; do
        played "$name" "$step /bin/$name \"\$@\" || exit; strike after"
    done
    # Without the owner, which only root can give.
    played install "$step shift 4; /usr/bin/install \"\$@\" || exit; strike after"
    played systemctl "$step"'case $1 in
        stop) rm -f FAKE/runs ;;
        start) FAKE/usr/local/bin/meshnet-agent played >FAKE/runs || { /bin/rm -f FAKE/runs; exit 1; } ;;
        disable) [ "$2" != --now ] || /bin/rm -f FAKE/runs ;;
        esac
        strike after'
    played id 'echo 0'
    played find 'exit 0'
    played journalctl 'exit 0'
    : >"$fake/hit"
    package good
}

# Where to, the version, and what is wrong with it.
programs() {
    counted=$(printf '%s' "$step" | sed "s#FAKE#$fake#g")
    cat >"$1/meshnet-agent" <<END
#!/bin/sh
version=$2
[ "\$#" != 0 ] || exit 2
if [ "\$1" = played ]; then
    echo "\$version"
    [ '$3' != broken ]
    exit
fi
$counted
[ "\$1" = adopt ] || exit 1
/bin/mkdir -p "\$2"
echo "\$3 \$4" >"\$2/spaces.json"
strike after
END
    cat >"$1/meshnet" <<END
#!/bin/sh
version=$2
$counted
[ '$3' != silent ] && [ -e $fake/runs ] || exit 3
[ "\$1" != join ] || echo "joined \$2"
strike after
END
    chmod 755 "$1/meshnet" "$1/meshnet-agent"
}

package() {
    case $1 in
    good) programs "$fake/package" new '' ;;
    *) programs "$fake/package" "$1" "$1" ;;
    esac
    sed "s#=/usr/local/bin#=$bin#; s#=/var/lib#=$fake/var/lib#; s#=/etc/#=$fake/etc/#
        s#/run/systemd#$fake/run/systemd#; s#^PATH=#PATH=$fake/bin:#" \
        "$here/install.sh" >"$fake/package/install.sh"
}

run() {
    echo 0 >"$fake/count"
    # The number of its process, for whoever wants to interrupt it.
    sh -c 'echo $$ >"$0/pid"; exec sh "$0/package/install.sh" "$@"' "$fake" "$@" \
        >"$fake/said" 2>&1
}

# What there is before: nothing, the version without a service, or one with it.
start_from() {
    begin
    case $1 in
    nothing) return ;;
    old)
        programs "$bin" old ''
        echo 'connect' >"$unit"
        printf 'MESHNET_JOIN="line"\nMESHNET_NAME="desk"\n' >"$fake/etc/meshnet-agent.env"
        ;;
    service)
        programs "$bin" older ''
        echo 'service' >"$unit"
        mkdir -p "$state"
        echo 'mine' >"$state/spaces.json"
        ;;
    esac
    "$bin/meshnet-agent" played >"$fake/runs"
}

# Everything that an installation may change.
all_of_it() {
    for file in "$bin/meshnet" "$bin/meshnet-agent" "$unit" "$fake/etc/meshnet-agent.env" \
        "$state/spaces.json" "$fake/runs"; do
        printf '%s: ' "${file#"$fake"}"
        if [ -e "$file" ]; then cksum <"$file"; else echo none; fi
    done
    (cd "$bin" && find . | sort)
    (cd "${unit%/*}" && find . | sort)
}

wrong() {
    echo "WRONG: $1"
    echo "--- it said:"
    cat "$fake/said"
    echo "--- there is:"
    all_of_it
    exit 1
}

is_new() {
    [ "$(cat "$fake/runs" 2>&1)" = new ] || wrong "$1: the new version does not run"
    [ "$(ls -A "$bin" | tr '\n' ' ')" = 'meshnet meshnet-agent ' ] ||
        wrong "$1: something is left behind"
    [ ! -e "$fake/etc/meshnet-agent.env" ] || wrong "$1: the old settings stay"
    grep -q 'meshnet-agent service' "$unit" || wrong "$1: this is not the new unit"
    case $2 in
    old) grep -qx 'line desk' "$state/spaces.json" ;;
    service) grep -qx mine "$state/spaces.json" ;;
    nothing) [ ! -e "$state/spaces.json" ] ;;
    esac || wrong "$1: the place in the network is lost"
}

as_it_was_or_new() {
    [ "$(all_of_it)" = "$was" ] || is_new "$1" "$from"
}

for from in nothing old service; do
    start_from "$from"
    was=$(all_of_it)
    run || wrong "$from: a good version is not installed"
    is_new "$from" "$from"
    steps=$(cat "$fake/count")
    for problem in broken silent; do
        start_from "$from"
        package "$problem"
        ! run || wrong "$from: a $problem version is installed"
        [ "$(all_of_it)" = "$was" ] || wrong "$from: not as it was after a $problem version"
    done
    echo "ok: from $from, a good version and two bad ones"

    at=1
    late=''
    while [ "$at" -le "$steps" ]; do
        for hit in 'INT before' 'INT after' 'TERM after' 'KILL before' 'KILL after'; do
            what="from $from, $hit step $at"
            start_from "$from"
            echo "$at $hit" >"$fake/hit"
            if run; then code=0; else code=$?; fi
            [ ! -s "$fake/hit" ] || wrong "$what: nothing was interrupted"
            case $hit in
            KILL*) ;;
            *)
                as_it_was_or_new "$what"
                [ "$code" != 0 ] || is_new "$what" "$from"
                ;;
            esac
            /bin/cp -a "$fake" "$aside"
            # Nobody has noticed, and goes on with the new version.
            if [ -e "$before" ] && [ "$(cat "$fake/runs" 2>&1)" = new ]; then
                mkdir -p "$state"
                echo 'another space' >>"$state/spaces.json"
                run || wrong "$what, much later again: not installed"
                grep -q 'another space' "$state/spaces.json" ||
                    wrong "$what, much later again: a space is lost"
                late=yes
                /bin/rm -r "${fake:?}"
                /bin/cp -a "$aside" "$fake"
            fi
            # The next version may be a bad one. Then what was there before it all still counts.
            package broken
            ! run || wrong "$what, then a broken version: it is installed"
            as_it_was_or_new "$what, then a broken version"
            /bin/rm -r "${fake:?}"
            /bin/mv "$aside" "$fake"
            run || wrong "$what, then again: not installed"
            is_new "$what, then again" "$from"
        done
        at=$((at + 1))
    done
    [ -n "$late" ] || wrong "$from: no cut was after the start of the new version"
    echo "ok: from $from, cut off at each of $steps steps"
done

start_from service
run --uninstall || wrong 'uninstall'
[ -e "$state/spaces.json" ] && [ ! -e "$unit" ] && [ ! -e "$fake/runs" ] ||
    wrong 'uninstall takes too much or too little'
! run --uninstall || wrong 'uninstall twice'
run --uninstall --forget || wrong 'forget after uninstall'
[ ! -e "$state" ] || wrong 'the keys stay'
! run --uninstall --forget || wrong 'forget twice'
start_from service
run --uninstall --forget || wrong 'uninstall and forget'
[ ! -e "$state" ] && [ ! -e "$unit" ] || wrong 'uninstall and forget leaves something'
echo "ok: uninstall, with and without the keys"

start_from nothing
run h/KEY desk || wrong 'join after the installation'
grep -q 'joined h/KEY' "$fake/said" || wrong 'the key was not used'
echo "ok: a key as argument"
