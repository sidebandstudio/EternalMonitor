Virtual Display Driver — bundled installer payload
==================================================

The single EternalMonitor-Setup.exe bundles a third-party signed virtual display
driver so non-technical testers never have to visit GitHub or install a driver by
hand. You only need to add the driver file here ONCE; after that, every installer
build picks it up automatically.

WHAT TO DOWNLOAD
----------------
1. Open:
   https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/26.12.3
2. Download this asset (the signed x64 driver package, ~190 KB):
   VirtualDisplayDriver-x64.Driver.Only.zip
3. Save it into THIS folder:
   installer\vendor\vdd\

That's it. The build script (scripts\build-installer.ps1) auto-detects any file
matching  *x64*Driver.Only*.zip  in this folder and stages its files in  driver\
inside the installer. Setup adds that package to Windows (elevated, no second
UAC). If no such file is present, the build still succeeds but produces an
APP-ONLY installer (no bundled driver) and prints a clear warning.

HOW SETUP USES IT
-----------------
The vendor has no setup program for this release, so Setup installs the package
itself (installer\scripts\vdd-driver-repair.ps1):
 - On a PC without the driver it adds the package and one device.
 - A working 25.05.03 driver normally stays in place. To try an upgrade,
   Setup needs one disabled device that EternalMonitor installed and at least
   two recorded driver failures since the last working picture. It skips PCs
   that lost their built-in panel, and PCs with several graphics cards and an
   active built-in panel. Get-KeepReason lists the checks.
 - After a switch, the device must start and expose a monitor. Otherwise
   Setup tries to restore the old package from the Windows driver store. If
   recovery fails, Setup asks for a restart and tries to turn the display off.
 - Repair follows a separate path when no device works. For our own install,
   Setup prefers the old package if Windows still has it. If it is gone,
   Setup can use the bundled package.
 - Setup leaves another app's driver alone. If that driver is unavailable,
   an in-app update can still finish. When run by hand, Setup asks the user
   to repair the app that installed the driver.
 - For an installation that used the vendor's setup, Uninstall removes its
   device, the 25.05.03 package, the vendor's files by name, its shortcuts
   and its entry in the Windows list of apps.
Windows may ask the user to approve SignPath Foundation when the package is
new to that PC. Setup skips the vendor's installer so it only needs to add one
package. After a refusal, run Setup by hand to try again.

LICENSE / ATTRIBUTION
---------------------
The Virtual Display Driver is a separate third-party program by the VirtualDrivers
project (https://github.com/VirtualDrivers/Virtual-Display-Driver). It is merely
bundled and installed by our installer — not linked into EternalMonitor. It is
MIT licensed, also at 26.12.3. The workflows put its LICENSE next to the package
as LICENSE-VirtualDisplayDriver.txt; keep it there when redistributing.

VERIFY BEFORE BUNDLING
----------------------
The zip is unsigned. The signed part is the catalog inside it (MttVDD.cat, by
SignPath Foundation), which Windows itself validates at install time. Verify the
download by hash; the vetted 26.12.3 asset is:
   SHA-256: 9238068c6288e05445381e7bfb111d71e1a554d44f5f9293d5156d181c83c066
   (Get-FileHash .\VirtualDisplayDriver-x64.Driver.Only.zip)
The release and Beta workflows pin this same hash and fail the build on
mismatch, or if the catalog's signature isn't valid.

NOTE: files in this folder (other than this README) are git-ignored so the binary
is not committed to the repository.
