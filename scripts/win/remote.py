"""Drive the reference PC using SSH and the console-session PowerShell runner."""
import base64
import ipaddress
import json
import os
import pathlib
import re
import subprocess
import sys

# EM_WIN_ROOT moves the runner's files, e.g. off a failing data drive.
ROOT = os.environ.get("EM_WIN_ROOT", r"D:\AgentWork\em-v030")
REPO = os.environ.get("EM_WIN_REPO", r"D:\AgentWork\Eternal-Monitor")
FFMPEG_BIN = os.environ.get("EM_WIN_FFMPEG_BIN", r"D:\AgentWork\sdk\ffmpeg-7.1.1-full_build-shared\bin")
EVIDENCE = pathlib.Path(os.environ.get("EM_EVIDENCE_DIR", "/Users/aldo/Desktop/EternalMonitor-Handoff/evidence"))
SSH_OPTIONS = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10",
               "-o", "ServerAliveInterval=10", "-o", "ServerAliveCountMax=3"]


def ssh_host():
    """Never silently control the reference PC while testing another receiver address."""
    host = os.environ.get("EM_WIN_SSH", "windows")
    if ("EM_WIN_ADDRESS" in os.environ) != ("EM_WIN_SSH" in os.environ):
        raise ValueError("Set EM_WIN_SSH together with EM_WIN_ADDRESS")
    if not re.fullmatch(r"[a-zA-Z0-9_][a-zA-Z0-9_.-]*", host):
        raise ValueError("EM_WIN_SSH must be an SSH host alias")
    return host


def stream_target():
    """Check both endpoints before issuing a console command or touching state."""
    ssh_host()
    try:
        address = str(ipaddress.IPv4Address(os.environ.get("EM_WIN_ADDRESS", "100.81.59.48")))
    except ipaddress.AddressValueError as error:
        raise ValueError("EM_WIN_ADDRESS must be the IPv4 address reachable by the receiver") from error
    gpu = os.environ.get("EM_WIN_GPU", "nvenc")
    if gpu not in ("nvenc", "amf"):
        raise ValueError("EM_WIN_GPU must be nvenc or amf")
    return address, gpu


def quote(value):
    return "'" + str(value).replace("'", "''") + "'"


def ps(command):
    encoded = base64.b64encode(("$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; "
                               "$OutputEncoding=[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); " + command).encode("utf-16-le")).decode()
    subprocess.run(["ssh", *SSH_OPTIONS, ssh_host(),
                    "powershell -NoProfile -OutputFormat Text -ExecutionPolicy Bypass -EncodedCommand " + encoded], check=True)


def script(name, arguments=""):
    return "& " + quote(ROOT + "\\scripts\\" + name + ".ps1") + " " + arguments


def session(command, detach=False, idle=False, timeout=600, run_level="Highest", quiet=False):
    if run_level not in ("Highest", "Limited"):
        raise ValueError("Run level must be Highest or Limited")
    options = "-Command " + quote(command) + " -TimeoutSec " + str(timeout)
    options += " -RunLevel " + run_level
    if detach:
        options += " -Detach"
    # Set only for a test window the user explicitly says is free. Keep the
    # idle guard for unattended runs and never persist this on the PC.
    if idle and os.environ.get("EM_PC_AVAILABLE") != "1":
        options += " -RequireIdle"
    ps(script("Invoke-InSession", options) + (" | Out-Null" if quiet else ""))


def pull(remote, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["scp", *SSH_OPTIONS, ssh_host() + ":" + remote.replace("\\", "/"), str(destination)], check=True)
    print(destination.resolve(), file=sys.stderr)


def main(args):
    if not args:
        raise ValueError("Usage: remote.sh stream-target|idle|sync|build|run-host|stop-host|shot|display-state|log|session-log|probe-log|pattern|probe|tone|firewall")
    action, *args = args
    print("Windows: " + action + " " + " ".join(args), file=sys.stderr, flush=True)
    if action == "stream-target" and not args:
        print(*stream_target())
    elif action == "idle" and not args:
        session("Write-Output 'Console input-idle check passed'", idle=True, timeout=30)
    elif action == "sync" and len(args) == 1:
        ps("New-Item -ItemType Directory -Force " + quote(ROOT + r"\scripts") + " | Out-Null")
        sources = sorted(pathlib.Path(__file__).parent.glob("*.ps1"))
        subprocess.run(["scp", *SSH_OPTIONS, *map(str, sources), ssh_host() + ":" + ROOT.replace("\\", "/") + "/scripts/"], check=True)
        ps(script("Sync-Repo", "-Branch " + quote(args[0]) + " -Repository " + quote(REPO)))
    elif action == "build" and all(a == "--release" for a in args):
        paths = " -Repository " + quote(REPO) + " -RunnerRoot " + quote(ROOT) + " -FFmpegBin " + quote(FFMPEG_BIN)
        ps(script("Build-Host", "-Test -Lint" + paths + (" -Release" if args else "")))
    elif action == "run-host":
        # Keep both Windows data folders in the fixture, even for builds
        # that support a temporary in-memory identity and pairing store.
        environment = {"APPDATA": ROOT + r"\state", "LOCALAPPDATA": ROOT + r"\local-state",
                       "ETERNAL_HEADLESS": "1", "ETERNAL_FPS": "60",
                       "ETERNAL_TRANSPORT_V3": "0"}
        for arg in args:
            key, sep, value = arg.partition("=")
            if not sep or not (re.fullmatch(r"ETERNAL_[A-Z0-9_]+", key) or key == "RUST_LOG"):
                raise ValueError("Host arguments must be ETERNAL_NAME=value")
            environment[key] = value
        # A shipped build ignores both test variables, so it would mirror the
        # PC's screens and could answer a cabled iPad.
        virtual_only = environment.get("ETERNAL_E2E_VIRTUAL_ONLY") == "1"
        if os.environ.get("EM_INSTALLED_HOST") == "1" and virtual_only:
            raise ValueError("A virtual-only test needs the usb-direct test build, not the installed host")
        if virtual_only and (os.environ.get("EM_CAPTURE_DISPLAY") != "virtual" or
                             environment.get("ETERNAL_USB_DIRECT") != "127.0.0.1:0"):
            raise ValueError("The virtual-only test requires the virtual display and an isolated USB endpoint")
        if virtual_only:
            environment["ETERNAL_KEYRING_IN_MEMORY"] = "1"
        pidfile = ROOT + r"\host.pid.json"
        ps("if (Test-Path " + quote(pidfile) + ") { throw 'A host run is already tracked; stop it before starting another' }")
        command = "; ".join("$env:" + k + "=" + quote(v) for k, v in environment.items())
        bitrate = float(os.environ.get("EM_BITRATE_MBPS", "15"))
        if not 4 <= bitrate <= 50:
            raise ValueError("EM_BITRATE_MBPS must be between 4 and 50")
        settings_dir = ROOT + r"\state\EternalMonitor"
        # This isolated fixture profile is separate from the installed product.
        settings = json.dumps(dict(bitrate_mbps=bitrate, target_fps=int(environment["ETERNAL_FPS"]), start_on_boot=False,
                                   require_pairing=os.environ.get("EM_REQUIRE_PAIRING", "0") == "1",
                                   stream_audio=os.environ.get("EM_AUDIO", "0") == "1",
                                   capture_display=os.environ.get("EM_CAPTURE_DISPLAY") or None))
        for folder in ("APPDATA", "LOCALAPPDATA"):
            command += "; if ($env:" + folder + " -cne " + quote(environment[folder]) + ") { throw 'Fixture state is not isolated' }"
            command += "; New-Item -ItemType Directory -Force " + quote(environment[folder]) + " | Out-Null"
        command += "; New-Item -ItemType Directory -Force " + quote(settings_dir) + " | Out-Null"
        command += "; [System.IO.File]::WriteAllText(" + quote(settings_dir + r"\settings.json")
        command += "," + quote(settings) + ",(New-Object System.Text.UTF8Encoding($false)))"
        command += "; $env:PATH=" + quote(FFMPEG_BIN + ";") + "+$env:PATH"
        executable = REPO + r"\target\release\eternal-host.exe"
        if virtual_only:
            executable = ROOT + r"\fixture\eternal-host.exe"
            verify = script("Open-VirtualTestHost", "-Path " + quote(executable))
            # Fail immediately in the calling shell, then lock and verify
            # again in the interactive job to cover an intervening rebuild.
            ps("$verified=" + verify + "; $verified.Dispose()")
        elif os.environ.get("EM_INSTALLED_HOST") == "1":
            executable = os.environ.get("EM_INSTALLED_HOST_PATH", ROOT + r"\installed\EternalMonitor-host.exe")
        window_option = "-WindowStyle Hidden" if environment["ETERNAL_HEADLESS"] == "1" else "-NoNewWindow"
        # Jobs keep TEMP in the runner root, D: by default, to spare C:. An
        # installed host has the user's TEMP and its own folder as working
        # directory, and its PowerShell VDD children inherit both, so launch
        # the host the same way.
        command += "; $userTemp=[Environment]::GetEnvironmentVariable('TEMP','User')"
        command += "; if ($userTemp) { $env:TEMP=$userTemp; $env:TMP=$userTemp }"
        if virtual_only:
            command += "; $verified=" + verify + "; try {"
        command += (" " if virtual_only else "; ") + "$p=Start-Process -PassThru " + window_option + " -FilePath " + quote(executable)
        command += " -WorkingDirectory " + quote(executable.rsplit("\\", 1)[0])
        command += " -ArgumentList '19876' -RedirectStandardOutput " + quote(ROOT + r"\host.log")
        command += " -RedirectStandardError " + quote(ROOT + r"\host.stderr.log")
        if virtual_only:
            command += " } finally { $verified.Dispose() }"
        command += "; @{id=$p.Id;start=$p.StartTime.ToUniversalTime().Ticks.ToString();path=$p.Path} | ConvertTo-Json | Set-Content " + quote(pidfile)
        command += "; $p.WaitForExit(); if ($p.ExitCode -ne 0) { throw ('Host exited with ' + $p.ExitCode) }"
        session(command, detach=True, idle=True, timeout=7200,
                run_level=os.environ.get("EM_RUN_LEVEL", "Highest"))
        ps("$deadline=(Get-Date).AddSeconds(60); while (!(Test-Path " + quote(pidfile) + ")) { "
           "if ((Get-Date) -gt $deadline) { throw 'Host did not start; inspect the interactive job' }; Start-Sleep -Milliseconds 100 }; "
           "$record=Get-Content " + quote(pidfile) + " -Raw | ConvertFrom-Json; "
           "$p=Get-Process -Id $record.id; if ($p.Path -ne $record.path -or "
           "$p.StartTime.ToUniversalTime().Ticks.ToString() -ne $record.start) { throw 'Host identity changed at startup' }; "
           # An autoconnecting app sends HELLO for about 10 s. A stalled disk
           # has held host startup for 25 s, so return only once it listens.
           "$deadline=(Get-Date).AddSeconds(60); while (!(Select-String -Path " + quote(ROOT + r"\host.log") +
           " -Pattern 'UDP transport ready' -Quiet)) { "
           "if ($p.HasExited) { throw 'Host exited during startup' }; "
           "if ((Get-Date) -gt $deadline) { throw 'Host did not start listening within 60 s' }; Start-Sleep -Milliseconds 100 }")
    elif action == "host-info" and not args:
        path = quote(ROOT + r"\host.pid.json")
        ps("if (Test-Path " + path + ") { Get-Content " + path + " -Raw } else { Write-Output 'null' }")
    elif action == "vdd-state" and not args:
        ps(script("Vdd-State"))
    elif action == "vdd-disable" and not args:
        session(script("Vdd-State", "-Disable"), timeout=60,
                run_level=os.environ.get("EM_RUN_LEVEL", "Highest"))
    elif action == "rss" and not args:
        ps("$record=Get-Content " + quote(ROOT + r"\host.pid.json") + " -Raw | ConvertFrom-Json; "
           "$p=Get-Process -Id $record.id; "
           "if ($p.Path -ne $record.path -or $p.StartTime.ToUniversalTime().Ticks.ToString() -ne $record.start) { "
           "throw 'The tracked host process identity changed' }; "
           "@{pid=$p.Id;rss_kib=[math]::Ceiling($p.WorkingSet64/1024)} | ConvertTo-Json -Compress")
    elif action == "stop-host" and args in ([], ["--kill"], ["--live"]):
        if args == ["--live"]:
            # Shuts down a host that must still be running; anything else fails.
            session(script("Stop-Host", "-RequireLive"), timeout=30)
        elif args:
            ps(script("Stop-Host", "-Force"))
        else:
            # Console-control delivery must originate in the host's desktop
            # session. Session 0 is reserved for the explicit kill path.
            session(script("Stop-Host"), timeout=30)
    elif action == "shot" and len(args) == 1:
        if not re.fullmatch(r"[A-Za-z0-9_-]+", args[0]):
            raise ValueError("Screenshot names use letters, digits, underscores and dashes")
        remote = ROOT + "\\shots\\" + args[0] + ".png"
        # A failed screenshot must not leave an earlier one to be checked.
        (EVIDENCE / "windows" / (args[0] + ".png")).unlink(missing_ok=True)
        options = "-Path " + quote(remote)
        if os.environ.get("EM_CAPTURE_DISPLAY") == "virtual":
            options += " -VirtualDisplay"
        session(script("Take-Screenshot", options))
        pull(remote, EVIDENCE / "windows" / (args[0] + ".png"))
    elif action == "display-state" and not args:
        # The session's job output also carries `query user`, so the state
        # goes through a file.
        path = quote(ROOT + r"\display-state.json")
        ps("if (Test-Path " + path + ") { Remove-Item " + path + " }")
        session(script("Display-State", "-Path " + path), timeout=60, quiet=True,
                run_level=os.environ.get("EM_RUN_LEVEL", "Highest"))
        ps("Get-Content " + path + " -Raw -Encoding UTF8")
    elif action == "log" and (not args or (len(args) == 2 and args[0] == "-n" and args[1].isdigit())):
        ps("Get-Content " + quote(ROOT + r"\host.log") + " -Encoding UTF8" + (" -Tail " + args[1] if args else ""))
    elif action == "session-log" and args in (["0"], ["1"], ["2"]):
        # The host's own log under the fixture APPDATA; 1 and 2 are the parts
        # host/src/logging.rs rotated away. A missing part prints nothing.
        path = ROOT + r"\state\EternalMonitor\logs\eternal-host-session.log" + ("." + args[0] if args[0] != "0" else "")
        ps("if (Test-Path " + quote(path) + ") { Get-Content " + quote(path) + " -Encoding UTF8 }")
    elif action == "stderr" and not args:
        ps("Get-Content " + quote(ROOT + r"\host.stderr.log") + " -Encoding UTF8")
    elif action == "gui" and len(args) in (2, 3) and args[0] in ("Home", "Device", "Settings", "Performance"):
        if len(args) == 3 and args[2] != '--connected':
            raise ValueError('The optional GUI flag is --connected')
        if not re.fullmatch(r"[A-Za-z0-9_-]+", args[1]):
            raise ValueError("Screenshot names use letters, digits, underscores and dashes")
        remote_path = ROOT + "\\shots\\" + args[1] + ".png"
        session(script("Inspect-Host", "-View " + quote(args[0]) + " -Path " + quote(remote_path) +
                       (" -Connected" if len(args) == 3 else "")), idle=True)
        pull(remote_path, EVIDENCE / "windows" / (args[1] + ".png"))
    elif action == "autostart" and len(args) == 1:
        if not re.fullmatch(r"[A-Za-z0-9_-]+", args[0]):
            raise ValueError('Autostart evidence name is invalid')
        remote_path = ROOT + "\\shots\\" + args[0] + ".png"
        session(script('Inspect-Host', '-View Settings -TestAutostart -Path ' + quote(remote_path)), idle=True)
        pull(remote_path, EVIDENCE / 'windows' / (args[0] + '.png'))
    elif action == "diagnostic" and len(args) == 2 and args[0] in ("h264", "hevc"):
        if not re.fullmatch(r"[A-Za-z0-9_-]+", args[1]):
            raise ValueError("Diagnostic row name is invalid")
        remote_path = ROOT + r"\state\EternalMonitor\diagnostics\amf-first-120-packets." + args[0]
        ps("& " + quote(FFMPEG_BIN + r"\ffmpeg.exe") +
           " -hide_banner -v error -xerror -f " + args[0] + " -i " + quote(remote_path) +
           " -f null NUL; if ($LASTEXITCODE -ne 0) { throw 'AMF diagnostic decode failed' }; "
           "if ((Get-Item " + quote(remote_path) + ").Length -eq 0) { throw 'AMF capture is empty' }; "
           "Write-Output 'Captured AMF packets decoded without errors'")
        pull(remote_path, EVIDENCE / "real" / args[1] / ("amf-first-120-packets." + args[0]))
    elif action == "probe-log" and not args:
        pull(ROOT + r"\input-probe.log", EVIDENCE / "windows" / "input-probe.log")
    elif action == "probe-info" and not args:
        ps("$line=Get-Content " + quote(ROOT + r"\input-probe.log") + " -First 1; "
           "$info=$line | ConvertFrom-Json; if ($info.event -ne 'Ready') { throw 'Probe is not ready' }; "
           "Get-Process -Id $info.pid -ErrorAction Stop | Out-Null; Write-Output $line")
    elif action == "probe-arm" and not args:
        # Capture starts on the viewer's first request. The viewer runs only
        # after the probe confirms focus, so wait for the host's listener here.
        # InputGestureTests waits separately for the live picture before tapping.
        log = quote(ROOT + r"\input-probe.log")
        ps("$deadline=(Get-Date).AddSeconds(30); while (!(Select-String -Path " +
           quote(ROOT + r"\host.log") + " -Pattern 'UDP transport ready' -Quiet)) { "
           "if ((Get-Date) -gt $deadline) { throw 'Host did not start listening before input arming' }; Start-Sleep -Milliseconds 100 }; "
           "New-Item -ItemType File -Force " + quote(ROOT + r"\probe.arm") + " | Out-Null; "
           "$deadline=(Get-Date).AddSeconds(10); while (!(Select-String -Path " + log +
           " -Pattern '\"event\":\"Armed\"' -Quiet)) { "
           "if ((Get-Date) -gt $deadline) { throw 'Input probe could not acquire foreground focus' }; Start-Sleep -Milliseconds 100 }; "
           "Write-Output 'Input probe armed with foreground focus'")
    elif action in ("pattern", "probe") and args in (["start"], ["stop"], ["start", "virtual"], ["start", "fullscreen"]):
        if len(args) == 2 and (action, args[1]) not in (("pattern", "virtual"), ("probe", "fullscreen")):
            raise ValueError("Only pattern supports virtual; only probe supports fullscreen")
        owner = os.environ.get("EM_PATTERN_OWNER", "") if action == "pattern" else ""
        if owner and not re.fullmatch("[0-9a-f]{32}", owner):
            raise ValueError("Invalid test pattern owner")
        flag = ROOT + "\\" + action + ("." + owner if owner else "") + ".stop"
        record = quote(ROOT + r"\pattern.pid.json")
        check_owner = ("if ([string]$r.owner -cne " + quote(owner)
                       + ") { throw 'Pattern belongs to a different run' }; ")
        if args == ["stop"]:
            if action == "probe":
                ps(script("Stop-Probe"))
            else:
                # Keep the process handle. Its PID file disappears during
                # window disposal, before PowerShell has actually exited.
                ps("$pattern=$null; if (Test-Path " + record + ") { "
                   "$r=Get-Content " + record + " -Raw | ConvertFrom-Json; " + check_owner +
                   "$pattern=Get-Process -Id $r.id -ErrorAction SilentlyContinue; "
                   "if ($pattern) { $null=$pattern.Handle; if ($pattern.Path -ne $r.path -or "
                   "$pattern.StartTime.ToUniversalTime().Ticks.ToString() -ne $r.start) { throw 'Pattern identity changed' } } }; "
                   "New-Item -ItemType File -Force " + quote(flag) + " | Out-Null; "
                   "if ($pattern -and !$pattern.WaitForExit(20000)) { throw 'The test pattern window did not exit' }; "
                   "Write-Output 'Test pattern exited'")
        else:
            if action == "pattern":
                # A stop requested before the pattern starts still applies:
                # the flag is cleared here, never by the starting pattern.
                ps("if (Test-Path " + record + ") { $r=Get-Content " + record + " -Raw | ConvertFrom-Json; "
                   "$p=Get-Process -Id $r.id -ErrorAction SilentlyContinue; "
                   "if ($p -and $p.StartTime.ToUniversalTime().Ticks.ToString() -eq $r.start) { "
                   "throw 'A test pattern is already running; stop it first' }; Remove-Item " + record + " }; "
                   "if (Test-Path " + quote(flag) + ") { Remove-Item " + quote(flag) + " }")
            if action == "probe":
                ps("if (Test-Path " + quote(ROOT + r"\input-probe.log") + ") { Remove-Item " + quote(ROOT + r"\input-probe.log") + " }")
            options = "-Seconds 7200"
            if owner:
                options += " -Owner " + quote(owner)
            if len(args) == 2:
                options += " -VirtualDisplay" if action == "pattern" else " -FullScreen"
            elif action == "pattern" and os.environ.get("EM_CAPTURE_DISPLAY") == "virtual":
                options += " -VirtualDisplay"
            elif action == "pattern" and os.environ.get("EM_CAPTURE_DISPLAY"):
                options += " -DisplayName " + quote(os.environ["EM_CAPTURE_DISPLAY"])
            session(script("Pattern-Window" if action == "pattern" else "Input-Probe", options),
                    detach=True, idle=True, timeout=7260,
                    run_level=os.environ.get("EM_RUN_LEVEL", "Highest"))
            if action == "pattern":
                ps("$deadline=(Get-Date).AddSeconds(60); while (!(Test-Path " + record + ")) { "
                   "if ((Get-Date) -gt $deadline) { throw 'Test pattern did not start' }; Start-Sleep -Milliseconds 100 }; "
                   "$r=Get-Content " + record + " -Raw | ConvertFrom-Json; " + check_owner)
            if action == "probe":
                ps("$deadline=(Get-Date).AddSeconds(60); while (!(Test-Path " + quote(ROOT + r"\input-probe.log") + ")) { "
                   "if ((Get-Date) -gt $deadline) { throw 'Probe did not start' }; Start-Sleep -Milliseconds 100 }; "
                   "while (!(Get-Content " + quote(ROOT + r"\input-probe.log") + " -First 1)) { "
                   "if ((Get-Date) -gt $deadline) { throw 'Probe did not become ready' }; Start-Sleep -Milliseconds 100 }")
    elif action == "tone" and len(args) == 1 and args[0].isdigit():
        session(script("Play-Tone", "-Seconds " + args[0]), timeout=int(args[0]) + 30)
    elif action == "firewall" and len(args) in (1, 2):
        if len(args) == 2 and args[1] != "--remove":
            raise ValueError("Usage: remote.sh firewall <path> [--remove]")
        ps(script("Set-Firewall", "-Program " + quote(args[0]) + (" -Remove" if len(args) == 2 else "")))
    else:
        raise ValueError("Invalid arguments for " + action)


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except subprocess.CalledProcessError as error:
        print(f"Windows command failed with exit {error.returncode}", file=sys.stderr)
        sys.exit(1)
    except ValueError as error:
        print(error, file=sys.stderr)
        sys.exit(1)
