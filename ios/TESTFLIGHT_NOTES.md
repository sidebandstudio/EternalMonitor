# EternalMonitor 0.3.7: What to Test

Windows 0.3.7 works with the free iPad app on the App Store, including
version 0.3.6. If you already have it, you can keep using it.

### Control the stream from the Windows tray

- Close the window and your iPad stays connected. Click the EternalMonitor
  icon near the clock to reopen the window. If you don't see it, click
  the up arrow first.
- Right-click the icon to see which iPad is connected, switch between
  **Mirror my screen** and **Second screen**, or restart the stream.
  If Windows can't start the second screen, the menu tells you that
  your iPad is mirroring.
- **Stop** disconnects the iPad and leaves the app open. **Start** lets
  it connect again. **Quit** exits the app.
- Prefer to exit when you close the window? Turn off **Keep running in
  the system tray** in Settings.

### Connections and displays

- PCs with several network adapters now reply from the address the
  iPad contacted. This helps when Ethernet, Wi-Fi and a VPN are active
  at the same time.
- Picture quality recovers more reliably after a slow connection or a
  switch between Wi-Fi and USB. Old stream workers can no longer stop
  their replacements.
- Setup removes extra copies of EternalMonitor's virtual display device.
  The Windows app gives clearer advice when an NVIDIA driver needs an
  update or the card can't encode video.
- Windows keeps your paired iPads and other settings when it encounters
  an option saved by a newer version that it doesn't recognize.
- A discovery fix reduces unnecessary CPU use while waiting for an iPad.

### iPad

- The App Store build directs you to the App Store for updates.
  The beta continues to use TestFlight.

### Known issues

- Second screen works best on Windows 11. On Windows 10, the virtual
  display may fail to start. You can still mirror your PC.
- If Windows is set to **PC screen only**, press Win+P and choose
  **Extend** to use the iPad as a second screen.

Thanks to Mankirat Singh for the tray controls and discovery fix (#314)
and to Kivan12 for preserving pairing and settings (#315).
