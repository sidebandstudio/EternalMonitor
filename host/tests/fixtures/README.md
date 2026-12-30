# Test fixtures

`vdd_settings-25.5.2.xml` is the default `vdd_settings.xml` from
[Virtual-Display-Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver)
25.5.2 (`Virtual Display Driver (HDR)/vdd_settings.xml`), byte for byte. It is
MIT licensed by its authors. `host/src/vdd_settings.rs` tests that the host
edits this file in place.

`vdd_settings-26.12.3.xml` is the same file from 26.12.3's
`VirtualDisplayDriver-x64.Driver.Only.zip`, byte for byte. It covers a separately
installed driver. The bundled package stays at 25.5.2.

`vdd_settings-25.5.2-cp949.xml` and `vdd_settings-25.5.2-cp936.xml` are that
file with a comment holding a folder path and a card name in non-ASCII text,
saved in Windows code page 949 and 936 as Notepad's ANSI does: the
`encoding='utf-8'` declaration stays. They were made with Python's `cp949` and
`gbk` codecs, so they do not depend on the Windows conversion under test.

`ipad_camera.txt` holds six pictures from the iPad app's `CameraEncoder`, cut by
its `CameraSender` in the simulator, one piece a line in hexadecimal: 1280x720,
red on the left and blue on the right, with a little more light in the red each
time. `host/src/camera/tests.rs` tests that the host decodes them.

`old/` holds what earlier versions left on a computer, written by each
version's own code and never by hand: `default` after its first start on
Windows 11, `changed` with every choice moved away from its default and two
devices paired, `other` with a third value where a choice has one, and
`mac-default` and `mac-changed` for the Mac app, which came with 0.4.
`0.4.0-beta.first` is the first public 0.4 Beta (aa161e9),
`0.4.0-beta.235` the one from 410f68cc. A folder lies as the app's own folder
does. Names, keys and addresses are made up. `host/tests/old_settings.rs`,
`host/tests/old_settings_window.rs` and a few tests beside the code that reads
a file check that all of it means the same in this version. A key may only be
missing or different there if the test names the decision. These files stay as
they are; a new release adds a folder.
