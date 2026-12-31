"""Make a simulator run file without writing host details into the shared build."""
import os
from pathlib import Path
import plistlib
import tempfile


def make_run(products, environment, *, screenshots=False, ui_app=None):
    products = Path(products)
    # Xcode expands __TESTROOT__ relative to this folder. Never use a
    # concurrent test's run file (or a leftover from an interrupted test).
    template = max((p for p in products.glob("*.xctestrun") if not p.name.startswith(".")),
                   key=lambda p: p.stat().st_mtime_ns)
    data = plistlib.loads(template.read_bytes())
    env = data["EternalMonitorUITests"].setdefault("EnvironmentVariables", {})
    # Older versions of both scripts wrote private values into the template.
    for key in ("EM_PAIRING_CODE", "EM_PAIRING_HOST_LOG", "EM_PAIRING_HOST", "EM_PRIVATE", "EM_DECK_HOST",
                "EM_INPUT_HOST_LOG", "EM_INPUT_HOST", "EM_LIFECYCLE_DIR",
                "EM_INPUT_WIDTH", "EM_INPUT_HEIGHT", "EM_ROLE_DIR", "EM_ROLE_TABLE",
                "EM_ROLE_WAY", "EM_ROLE_HOST", "EM_ROLE_USB_PORT", "EM_ROLE_PAIR_OVER_WIFI",
                "EM_USB_CONSENT_PORT"):
        env.pop(key, None)
    env.update(environment)
    if ui_app is not None:
        # The cable consent test and the streaming run use the same Release
        # app, including when the matrix has prebuilt Debug UI test runners.
        target = data["EternalMonitorUITests"]
        app = str(Path(ui_app).resolve(strict=True))
        old = target["UITargetAppPath"]
        target["UITargetAppPath"] = app
        target["DependentProductPaths"] = [
            app if path == old else path for path in target["DependentProductPaths"]
            if not path.startswith(old + "/")
        ]
    if screenshots:
        for target in ("EternalMonitorTests", "EternalMonitorUITests"):
            if target in data:
                data[target]["PreferredScreenCaptureFormat"] = "screenshots"
    payload = plistlib.dumps(data)
    with tempfile.NamedTemporaryFile(prefix=".em-", suffix=".xctestrun", dir=products, delete=False) as run:
        try:
            run.write(payload)
            run.flush()
        except OSError:
            os.unlink(run.name)
            raise
    return run.name
