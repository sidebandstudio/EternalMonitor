"""Measure pointer motion and video over the same interval on the device."""
import argparse
import json
import math
from pathlib import Path
import re
import time


COUNTERS = ("states", "drawn", "moves", "decoded", "shapes")


def measure(log, mode, window):
    """Return the first complete window after startup, or None while waiting."""
    streaming = False
    ready = start = previous = None
    for line in log.splitlines():
        if line.startswith("E2E_FIRST_FRAME "):
            if streaming:
                raise ValueError("multiple video sessions")
            streaming = True
        if not streaming or not line.startswith("E2E_POINTER "):
            continue
        sample = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", line)}
        if "monotonic_ms" not in sample or not all(k in sample for k in COUNTERS):
            raise ValueError("incomplete pointer sample, rebuild the simulator app")
        now = sample["monotonic_ms"]
        if previous is not None:
            if now <= previous["monotonic_ms"]:
                raise ValueError("pointer sample clock did not advance")
            if any(sample[k] < previous[k] for k in COUNTERS):
                raise ValueError("pointer or video counter reset")
        previous = sample

        # First decode may precede the first drawn pointer by seconds.
        # Older clients receive the pointer in the video instead.
        if ready is None:
            if sample["moves" if mode == "draws" else "decoded"]:
                ready = now
            continue
        if start is None:
            if now - ready >= 2_000:
                start = sample
            continue
        elapsed = (now - start["monotonic_ms"]) / 1_000
        if elapsed >= window:
            delta = {k: sample[k] - start[k] for k in COUNTERS}
            return dict(mode=mode, window_s=elapsed, **delta,
                        pointer_states_per_s=round(delta["states"] / elapsed, 1),
                        moves_per_s=round(delta["moves"] / elapsed, 1),
                        frames_per_s=round(delta["decoded"] / elapsed, 2),
                        shapes_total=sample["shapes"], states_total=sample["states"], drawn_total=sample["drawn"])
    return None


def problems(result):
    window = result["window_s"]
    errors = []
    if result["mode"] == "draws":
        if result["moves"] < 15 * window:
            errors.append("the pointer barely moved on the iPad")
        if result["shapes_total"] < 1:
            errors.append("no pointer image arrived")
        # The 750 ms keepalive, and nothing for the moves.
        if result["decoded"] > window / 0.75 + 3:
            errors.append("video frames decoded while only the pointer moved")
    else:
        if result["states_total"] or result["drawn_total"]:
            errors.append("an older app got pointer messages")
        if result["decoded"] < 15 * window:
            errors.append("pointer moves did not arrive as video frames")
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["draws", "legacy"])
    parser.add_argument("window", type=float)
    parser.add_argument("app_log", type=Path)
    parser.add_argument("host_log", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    if not math.isfinite(args.window) or args.window <= 0:
        parser.error("the measurement window must be positive")

    deadline = time.monotonic() + 60 + 2 + args.window
    while time.monotonic() < deadline:
        if args.app_log.exists():
            # The app may be writing the final line.
            log = args.app_log.read_text(errors="replace").rpartition("\n")[0]
            try:
                result = measure(log, args.mode, args.window)
            except ValueError as exc:
                raise SystemExit(f"FAIL [{args.mode}]: {exc}") from exc
            if result:
                break
        time.sleep(0.25)
    else:
        raise SystemExit(f"FAIL [{args.mode}]: no complete pointer measurement after the first frame")

    host = re.sub(r"\x1b\[[0-9;]*m", "", args.host_log.read_text(errors="replace"))
    sent = re.findall(r"pointer_sent=(\d+)", host)
    result["host_pointer_sent_last_summary"] = int(sent[-1]) if sent else None
    args.output.write_text(json.dumps(result, indent=1) + "\n")
    print(json.dumps(result))
    errors = problems(result)
    if errors:
        raise SystemExit(f"FAIL [{args.mode}]: " + "; ".join(errors))
    print(f"PASS [{args.mode}]")


if __name__ == "__main__":
    main()
