#!/bin/sh
# Tries install.sh without root and without touching this computer: a copy with every path moved
# into one folder, played programs and a played systemd, OpenRC or procd. Every installation is
# cut off once at each of its steps, by Ctrl-C and by a power cut.
#   packaging/linux/test.sh [systemd|openrc|procd]     without a word all three, at the same time
set -eu
if [ "$#" = 0 ]; then
    for manager in systemd openrc procd; do
        "$0" "$manager" &
        all="${all-} $!"
    done
    result=0
    for one in $all; do wait "$one" || result=1; done
    exit "$result"
fi
manager=$1
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
base=$(mktemp -d /tmp/meshnet-install-test.XXXXXX)
trap 'rm -r "${base:?}"' EXIT
fake=$base/computer
aside=$base/aside
bin=$fake/usr/local/bin
state=$fake/var/lib/meshnet-agent
unit=$fake/etc/init.d/meshnet-agent
case $manager in
systemd) unit=$fake/etc/systemd/system/meshnet-agent.service ;;
procd)
    bin=$fake/usr/bin
    state=$fake/etc/meshnet-agent
    ;;
esac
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
    mkdir -p "$fake/bin" "${unit%/*}" "$bin" "${state%/*}" "$fake/package" "$fake/sbin" \
        "$fake/dev/net" "$fake/etc/config"
    : >"$fake/dev/net/tun"
    : >"$fake/etc/config/firewall"
    case $manager in
    systemd) mkdir -p "$fake/run/systemd/system" ;;
    openrc) mkdir -p "$fake/run/openrc" ;;
    procd) cp /bin/sh "$fake/sbin/procd" ;;
    esac
    for name in cp mv rm mkdir; do
        played "$name" "$step /bin/$name \"\$@\" || exit; strike after"
    done
    service='case $action in
        stop) rm -f FAKE/runs ;;
        start) BIN/meshnet-agent played >FAKE/runs || { /bin/rm -f FAKE/runs; exit 1; } ;;
        esac
        strike after'
    service=$(printf '%s' "$service" | sed "s#BIN#$bin#")
    played systemctl "$step action=\$1; $service"
    played rc-service "$step action=\$3; $service"
    played rc-update "$step strike after"
    # The unit itself is the program there, and this what understands it.
    played rc.common "$step action=\$2; $service"
    played uci 'case $* in *batch) cat >FAKE/door ;; *delete*) /bin/rm FAKE/door ;; *get*) [ -e FAKE/door ] && echo ACCEPT ;; esac'
    played chown 'exit 0'
    played sleep 'exit 0'
    played ls 'exit 0'
    played id 'echo 0'
    played journalctl 'exit 0'
    played logread 'exit 0'
    : >"$fake/hit"
    package good
}

# Where to, the version, and what is wrong with it.
programs() {
    counted=$(printf '%s' "$step" | sed "s#FAKE#$fake#g")
    cat >"$1/meshnet-agent" <<END
#!/bin/sh
version=$2
[ "\$#" != 0 ] || { echo 'usage: meshnet-agent service'; exit 2; }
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
[ '$3' != silent ] && [ -e $fake/runs ] || { strike after; exit 3; }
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
    sed "s#=/usr/local/bin#=$fake/usr/local/bin#; s#=/usr/bin#=$fake/usr/bin#
        s#=/var/#=$fake/var/#; s#=/etc/#=$fake/etc/#; s#=/dev/#=$fake/dev/#
        s#-d /run/#-d $fake/run/#; s#-x /sbin/#-x $fake/sbin/#; s#/etc/rc.common#$fake/bin/rc.common#
        s#/etc/init.d/firewall#true#; s#^PATH=#PATH=$fake/bin:#" \
        "$here/install.sh" >"$fake/package/install.sh"
}

run() {
    echo 0 >"$fake/count"
    # The number of its process, for whoever wants to interrupt it.
    sh -c 'echo $$ >"$0/pid"; exec sh "$0/package/install.sh" "$@"' "$fake" "$@" \
        >"$fake/said" 2>&1
}

# A unit from before. Where it is a program, it has to be one.
unit_of() {
    printf '#!/bin/sh %s/bin/rc.common\n%s\n' "$fake" "$1" >"$unit"
    chmod 755 "$unit"
}

# What there is before: nothing, the version without a service, or one with it.
start_from() {
    begin
    case $1 in
    nothing) return ;;
    old)
        programs "$bin" old ''
        unit_of connect
        printf 'MESHNET_JOIN="line"\nMESHNET_NAME="desk"\n' >"$fake/etc/meshnet-agent.env"
        ;;
    service)
        programs "$bin" older ''
        unit_of service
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
    echo "WRONG: $manager, $1"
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
    grep -q "service $state" "$unit" || wrong "$1: this is not the new unit"
    [ "$manager" != procd ] || grep -q 'input=ACCEPT' "$fake/door" ||
        wrong "$1: the firewall is closed"
    case $2 in
    old) grep -qx 'line desk' "$state/spaces.json" ;;
    service) grep -qx mine "$state/spaces.json" ;;
    nothing) [ ! -e "$state/spaces.json" ] ;;
    esac || wrong "$1: the place in the network is lost"
}

as_it_was_or_new() {
    [ "$(all_of_it)" = "$was" ] || is_new "$1" "$from"
}

# The version without a service was for systemd only.
[ "$manager" = systemd ] && all='nothing old service' || all='nothing service'
for from in $all; do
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
    echo "ok: $manager, from $from, a good version and two bad ones"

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
    echo "ok: $manager, from $from, cut off at each of $steps steps"
done

start_from service
run || wrong 'upgrade before uninstall'
run --uninstall || wrong 'uninstall'
[ -e "$state/spaces.json" ] && [ ! -e "$fake/door" ] && [ ! -e "$unit" ] && [ ! -e "$fake/runs" ] ||
    wrong 'uninstall takes too much or too little'
! run --uninstall || wrong 'uninstall twice'
run --uninstall --forget || wrong 'forget after uninstall'
[ ! -e "$state" ] || wrong 'the keys stay'
! run --uninstall --forget || wrong 'forget twice'
start_from service
run --uninstall --forget || wrong 'uninstall and forget'
[ ! -e "$state" ] && [ ! -e "$unit" ] || wrong 'uninstall and forget leaves something'
echo "ok: $manager, uninstall, with and without the keys"

start_from nothing
run h/KEY desk || wrong 'join after the installation'
grep -q 'joined h/KEY' "$fake/said" || wrong 'the key was not used'
echo "ok: $manager, a key as argument"

start_from nothing
/bin/rm -rf "${fake:?}/run" "${fake:?}/sbin"
! run || wrong 'it is installed where nobody starts it'
grep -q 'neither systemd' "$fake/said" || wrong 'it does not say what is missing'
start_from nothing
printf '#!/bin/sh\necho "syntax error"\nexit 2\n' >"$fake/package/meshnet-agent"
! run || wrong 'a program for another CPU is installed'
grep -q 'does not work on this computer' "$fake/said" || wrong 'it does not say that the CPU is wrong'
start_from service
was=$(all_of_it)
package silent
# A terminal that is gone takes no words.
if sh -c 'exec sh "$0/package/install.sh" >/dev/full 2>&1' "$fake"; then wrong 'a silent version'; fi
[ "$(all_of_it)" = "$was" ] || wrong 'without a terminal: not as it was'
start_from nothing
/bin/rm "$fake/dev/net/tun"
! run || wrong 'it is installed without the driver of the card'
[ ! -e "$unit" ] && [ -z "$(ls -A "$bin")" ] || wrong 'it leaves something without the driver'
echo "ok: $manager, what is missing is noticed before anything changes"
