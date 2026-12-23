# EternalMonitor 0.3.9: What to Test

This is an update for the PC. It works with the free iPad app on the App
Store, so your iPad needs nothing new. One feature is different: **Graphics
tablet** needs the iPad app from TestFlight for now.

### Setup and the app are signed

- Windows now shows who made EternalMonitor: the publisher is **Ali Younes**,
  the developer behind Sideband Studio.
- **Windows protected your PC** can still appear for a while, until Windows
  knows the new signature. If you downloaded Setup from eternalmonitor.dev,
  click **More info**, then **Run anyway**.
- Setup closes a running EternalMonitor by itself. The app also starts on
  PCs that don't have Microsoft's C runtime.

### Better help when a connection stops

- Open **Stream** and choose **Check connection** to check the network,
  firewall, USB connection, Second screen and app compatibility. You can
  review a short summary before you send it with **Get help**.
- Choose **Update after streaming** to install an update once you stop, so it
  doesn't interrupt your session.

### Faster and lighter

- EternalMonitor uses less memory while it waits for an iPad.
- Mirroring a monitor that is turned in Windows is much faster, above all
  at 4K.
- A stream that was stopped or restarted can no longer show a wrong notice
  or skip the graphics card in the next one.
- After a network change, the PC tries an address again that Windows refused
  before.

### New for the TestFlight app: Graphics tablet

Draw or point on the iPad while you watch your PC's own monitor. The PC
sends no picture or sound.

- This needs the [iPad app from TestFlight](https://eternalmonitor.dev/download.html#ipad)
  for now. If you connect an iPad with the App Store app, the PC goes back
  to Mirror or Second screen by itself.
- On Windows, open **Stream** and choose **Graphics tablet** under **Use the
  iPad as**. **Map to** picks the monitor.
- On the iPad, turn on **Control PC** in Settings and connect. **Active area**
  sets which part of the iPad you draw on, and whether you use Apple Pencil
  or a finger.
- **Move without clicking** aims with the pointer and leaves clicking to your
  keyboard or mouse, as in osu!.

Thanks to Mankirat Singh for the lower memory use (#320).
