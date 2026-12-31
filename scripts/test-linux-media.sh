#!/usr/bin/env bash
# Test loopback, device-only sound, Deck and the camera on a private
# PipeWire graph in a VM.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$work" XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/config"
export XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache"
mkdir -m 700 "$XDG_RUNTIME_DIR"
# Keep the private WirePlumber instance off the VM's audio hardware.
# Its null output will exercise the same graph even with a virtual sound card.
mkdir -p "$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d"
cat >"$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d/90-test-isolation.conf" <<'EOF'
wireplumber.profiles = {
    main = {
        monitor.alsa = disabled
        monitor.alsa-midi = disabled
        monitor.bluez = disabled
        monitor.bluez-midi = disabled
    }
}
EOF
unset DISPLAY XAUTHORITY WAYLAND_DISPLAY WAYLAND_SOCKET DBUS_SESSION_BUS_ADDRESS
unset PULSE_SERVER PULSE_RUNTIME_PATH PULSE_SINK PIPEWIRE_REMOTE PIPEWIRE_RUNTIME_DIR
export PULSE_SERVER="unix:$XDG_RUNTIME_DIR/pulse/native" PIPEWIRE_REMOTE=pipewire-0
dbus-run-session -- bash -euc '
    pipewire >"$HOME/pipewire.log" 2>&1 &
    pw=$!
    for i in {1..80}; do [[ -S "$XDG_RUNTIME_DIR/pipewire-0" ]] && break; sleep .1; done
    wireplumber >"$HOME/wireplumber.log" 2>&1 &
    wp=$!
    pipewire-pulse >"$HOME/pulse.log" 2>&1 &
    pulse=$!
    # Expanded on exit: the sound server is restarted below.
    trap "kill \$pulse \$wp \$pw 2>/dev/null || true; wait || true" EXIT
    for i in {1..100}; do
        [[ $(pactl get-default-sink 2>/dev/null) == auto_null ]] && break
        sleep 0.1
    done
    if [[ $(pactl get-default-sink) != auto_null ]]; then
        echo "Run this test in a disposable VM with only a null sink." >&2
        exit 1
    fi
    export ETERNAL_TEST_AUDIO=null
    scripts/linux-cargo.sh build --locked -p eternal-host --bin eternal-host
    export ETERNAL_TEST_AUDIO_HOST="${CARGO_TARGET_DIR:-$PWD/target}/debug/eternal-host"
    scripts/linux-cargo.sh test --locked -p eternal-host --lib -- --ignored \
        monitor_delivers_output deck_changes_only_the_test_sink \
        viewer_negotiates_each_offered_size_and_comes_back_at_another \
        second_viewer_sees_nothing_until_let_in unsupported_size_is_never_claimed \
        viewer_that_comes_back_sees_nothing_from_before \
        a_short_lived_link_does_not_end_this_camera_or_another \
        camera_comes_back_alone_after_pipewire_removes_its_node \
        pipewire_readers_need_individual_approval_and_stop_together \
        connected_viewer_receives_only_requested_frames --test-threads=1

    # Establish a deliberate default input inside the private server.
    # Sharing the iPad microphone must leave this choice alone.
    input=$(pactl load-module module-remap-source master=auto_null.monitor source_name=test_input)
    for i in {1..100}; do
        pactl list short sources | cut -f2 | grep -qx test_input && break
        sleep .1
    done
    pactl set-default-source test_input
    for i in {1..100}; do
        [[ $(pactl get-default-source) == test_input ]] && break
        sleep .1
    done
    [[ $(pactl get-default-source) == test_input ]]
    APPDATA="$HOME/mic-window" ETERNAL_TEST_AUDIO=mic scripts/linux-cargo.sh test --locked -p eternal-host --lib -- \
        --ignored pipewire_microphone_needs_fresh_audio_and_stays_silent_after_stop --test-threads=1
    pactl unload-module "$input"

    # Device-only sound. A speaker in PipeWire itself outlives a restart of
    # pipewire-pulse, as a sound card would; the tests plug in others.
    pw-cli create-node adapter "{ factory.name=support.null-audio-sink node.name=test_speaker node.description=Speaker media.class=Audio/Sink object.linger=true audio.position=[ FL FR ] }" >/dev/null
    for i in {1..100}; do
        pactl list short sinks | cut -f2 | grep -qx test_speaker && break
        sleep 0.1
    done
    pactl set-default-sink test_speaker
    for i in {1..100}; do
        [[ $(pactl get-default-sink) == test_speaker ]] && break
        sleep 0.1
    done
    [[ $(pactl get-default-sink) == test_speaker ]]
    export ETERNAL_TEST_AUDIO=route
    route_tests() {
        scripts/linux-cargo.sh test --locked -p eternal-host --lib -- --ignored --test-threads=1 "$@"
    }
    route_tests device_only_sound_reaches_only_the_device_and_comes_back \
        a_dead_helper_gives_the_output_back \
        a_switch_that_fails_leaves_the_output_until_the_host_lets_go \
        a_helper_that_dies_before_the_switch_leaves_the_speaker_alone \
        no_output_is_guessed_when_the_speaker_left \
        a_return_to_the_device_during_a_speaker_change_keeps_the_route \
        a_speaker_picked_by_hand_or_plugged_in_stays \
        a_new_speaker_survives_an_immediate_capture_restart \
        the_pc_plays_again_when_the_helper_dies_and_the_choice_stays \
        a_new_capture_waits_for_the_last_to_give_its_route_back
    # Each of these ends a host of its own by force, and is a next start in
    # a process of its own.
    route_tests ended_together_are_given_back_at_the_next_start
    # A test stops the sound server, and starts it again, by creating these.
    export ETERNAL_TEST_STOP_SERVER="$HOME/stop-server"
    export ETERNAL_TEST_START_SERVER="$HOME/start-server"
    across_restarts() {
        route_tests "$@" &
        local test=$!
        while kill -0 $test 2>/dev/null; do
            if [[ -e $ETERNAL_TEST_STOP_SERVER ]]; then
                rm "$ETERNAL_TEST_STOP_SERVER"
                kill $pulse
                wait $pulse || true
            fi
            if [[ -e $ETERNAL_TEST_START_SERVER ]]; then
                rm "$ETERNAL_TEST_START_SERVER"
                pipewire-pulse >>"$HOME/pulse.log" 2>&1 &
                pulse=$!
            fi
            sleep 0.1
        done
        wait $test
    }
    across_restarts the_same_audio_session_survives_a_server_restart
    across_restarts helper_dies_during_a_sound_server_restart_is_given_back_in_the_same_run
    across_restarts end_during_a_sound_server_restart
    route_tests end_before_the_sound_server_restarts
    # The next start begins while the sound server is down, and says when to
    # start it again.
    kill $pulse
    wait $pulse || true
    across_restarts gives_back_a_route_lost_in_a_sound_server_restart
'
