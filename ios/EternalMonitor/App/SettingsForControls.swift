import SwiftUI

/// What the controls over the picture take over: sound, the picture's fit,
/// keeping the screen awake, and where the mode is chosen. Once they are
/// there, this file and its line in `SettingsView` go.
struct SettingsForControls: View {
    @EnvironmentObject private var settings: AppSettings

    var body: some View {
        SettingsCard {
            SettingsSwitch(title: L("Play PC audio"), isOn: $settings.playPCaudio, id: "settings.playPCaudio")
            SettingsLine()
            SettingsMenu(title: L("Picture"), selection: $settings.pictureFit,
                         value: settings.pictureFit == .fit ? L("Fit") : L("Fill"), id: "settings.pictureFit") {
                Text(L("Fit")).tag(PictureFit.fit)
                Text(L("Fill")).tag(PictureFit.fill)
            }
            SettingsLine()
            SettingsSwitch(title: L("Keep screen awake"), isOn: $settings.keepScreenAwake, id: "settings.keepScreenAwake")
        }
        SettingsNote(text: L("Your PC chooses whether this iPad mirrors its screen or works as a second screen. In EternalMonitor on the PC, pick Mirror or Second screen. This iPad reconnects by itself."))
            .accessibilityIdentifier("settings.screenMode")
        SettingsNote(text: "While touch controls the PC, tap with three fingers to show the controls.")
    }
}
