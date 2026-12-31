// A QPoint returned by QML is a live reference to the property.
function snapshot(p) { return { x: p.x, y: p.y }; }
let previous = snapshot(workspace.cursorPos);
let checkAt = 0;
function moved() {
    // Normal teardown unloads this script immediately. After SIGKILL the
    // host's unique bus name is gone for good. Stop watching motion and
    // remove only this instance, without installing a persistent script.
    const now = Date.now();
    if (now >= checkAt) {
        checkAt = now + 5000;
        callDBus("org.freedesktop.DBus", "/org/freedesktop/DBus",
                 "org.freedesktop.DBus", "NameHasOwner", "DESTINATION",
                 function(alive) {
            if (alive !== false) return;
            workspace.cursorPosChanged.disconnect(moved);
            callDBus("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting",
                     "unloadScript", "SCRIPT_NAME");
        });
    }
    const old = previous;
    const p = workspace.cursorPos;
    previous = snapshot(p);
    const output = workspace.screenAt(p);
    if (!output) return;
    const g = output.geometry;
    if (p.x !== g.x && p.x !== g.x + g.width - 1 &&
        p.y !== g.y && p.y !== g.y + g.height - 1) return;
    callDBus("DESTINATION", "/org/eternalmonitor/Edge", "org.eternalmonitor.Edge",
             "Arrived", JSON.stringify([old.x, old.y, p.x, p.y, options.edgeBarrier || 0]));
}
workspace.cursorPosChanged.connect(moved);
