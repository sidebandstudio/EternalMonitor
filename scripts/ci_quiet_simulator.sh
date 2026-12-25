#!/usr/bin/env bash
# Turn off what a simulator does by itself and no test needs. Only on GitHub,
# where the Mac and its simulator are thrown away.
#
#   ci_quiet_simulator.sh UDID    the simulator, booted
#
# A new simulator starts its widgets, search, photos, Siri, news and the rest at
# once, and the Mac indexes its files. That kept the three processors busy for
# ten minutes, with several hundred threads waiting, while the tests ran.
# gamed has to stay: without it every launch of an app waits ten seconds.
set -euo pipefail
UDID="$1"
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "Not on GitHub: the simulator stays as it is"; exit 0; }
began=$SECONDS
# The setting can still be changing on a Mac that has just started.
for _ in 1 2 3 4 5; do sudo mdutil -a -i off > /dev/null 2>&1 && break; sleep 2; done
USER_JOBS=(
    amsengagementd ap.adprivacyd ap.promotedcontentd appstored askpermissiond assetsd assistantd biomed bird
    calaccessd chronod cloudd dataaccess.dataaccessd email.maild financed followupd geoanalyticsd healthappd healthd
    homed intelligenceplatformd itunescloudd knowledgeconstructiond Maps.mapssyncd mediaanalysisd mobileassetd
    nanotimekitcompaniond navd newsd parsec-fbf parsecd passd photoanalysisd proactiveeventtrackerd progressd remindd
    routined SafariBookmarksSyncAgent searchd siriactionsd siriinferenced siriknowledged sirittsd
    spotlightknowledged spotlightknowledged.updater suggestd swcd tipsd translationd triald videosubscriptionsd
    voiced weatherd
)
SYSTEM_JOBS=(apsd diagnosticd)
off() { xcrun simctl spawn "$UDID" launchctl bootout "$1" > /dev/null 2>&1 && echo "$1" || true; }
export -f off
export UDID
stopped=$({ printf "system/com.apple.%s\n" "${SYSTEM_JOBS[@]}"; printf "user/$(id -u)/com.apple.%s\n" "${USER_JOBS[@]}"; } \
    | xargs -P 8 -I{} bash -c 'off {}')
echo "Turned off $(wc -l <<< "$stopped" | tr -d ' ') of $((${#USER_JOBS[@]} + ${#SYSTEM_JOBS[@]})) in $((SECONDS - began)) s"
