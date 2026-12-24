; Setup's window: one page that stays from the first question until the app is
; there (docs/design.md has the look, texts.iss the words, assets\draw.py the
; picture). Inno Setup still does all the work behind it: the page only covers
; the wizard, presses its Next button and shows what it reports. A silent run
; shows the same page, or nothing when the app's own update window is there.

[Code]
type
  TSpot = record
    X, Y: Longint;
  end;
  TEdges = record
    Left, Top, Right, Bottom: Longint;
  end;
  TContrast = record
    Size, Flags, Scheme: Longword;
  end;

{ What the page shows. }
type
  TShows = (shHome, shNoSpace, shWorking, shOpening, shReady, shProblem, shRestart, shBlocked);

{ What this Setup does to the EternalMonitor that is there. }
type
  TDoes = (doInstall, doUpdate, doRepair, doGoBack);

function SetTimer(Window, Id, Every, Callback: Longword): Longword;
  external 'SetTimer@user32.dll stdcall setuponly';
function KillTimer(Window, Id: Longword): Boolean;
  external 'KillTimer@user32.dll stdcall setuponly';
function GetTickCount: Longword;
  external 'GetTickCount@kernel32.dll stdcall setuponly';
function GetDpiForSystem: Longword;
  external 'GetDpiForSystem@user32.dll stdcall setuponly';
function ReadWorkArea(Action, Param: Longword; var Area: TEdges; Update: Longword): Boolean;
  external 'SystemParametersInfoW@user32.dll stdcall setuponly';
function ReadContrast(Action, Param: Longword; var Contrast: TContrast; Update: Longword): Boolean;
  external 'SystemParametersInfoW@user32.dll stdcall setuponly';
function ReadSwitch(Action, Param: Longword; var IsOn: Longword; Update: Longword): Boolean;
  external 'SystemParametersInfoW@user32.dll stdcall setuponly';
function GetCursorPos(var Spot: TSpot): Boolean;
  external 'GetCursorPos@user32.dll stdcall setuponly';
function ClientToScreen(Window: Longword; var Spot: TSpot): Boolean;
  external 'ClientToScreen@user32.dll stdcall setuponly';
function CreatePopupMenu: Longword;
  external 'CreatePopupMenu@user32.dll stdcall setuponly';
function AppendMenu(Menu, Flags, Id: Longword; Text: String): Boolean;
  external 'AppendMenuW@user32.dll stdcall setuponly';
function TrackPopupMenu(Menu, Flags: Longword; X, Y, Reserved: Longint; Window, Area: Longword): Longint;
  external 'TrackPopupMenu@user32.dll stdcall setuponly';
function DestroyMenu(Menu: Longword): Boolean;
  external 'DestroyMenu@user32.dll stdcall setuponly';
function FindWindowEx(Parent, After, ClassName: Longword; Title: String): Longword;
  external 'FindWindowExW@user32.dll stdcall setuponly';
function GetClassName(Window: Longword; Name: String; Size: Longint): Longint;
  external 'GetClassNameW@user32.dll stdcall setuponly';
function IsWindowVisible(Window: Longword): Boolean;
  external 'IsWindowVisible@user32.dll stdcall setuponly';
function AllowSetForegroundWindow(Process: Longword): Boolean;
  external 'AllowSetForegroundWindow@user32.dll stdcall setuponly';
procedure NotifyWinEvent(Event, Window: Longword; ObjectId, Child: Longint);
  external 'NotifyWinEvent@user32.dll stdcall setuponly';
function DwmSetWindowAttribute(Window, Attribute: Longword; var Value: Longword; Size: Longword): Longint;
  external 'DwmSetWindowAttribute@dwmapi.dll stdcall setuponly';
function SetStretchBltMode(Canvas: Longword; Mode: Longint): Longint;
  external 'SetStretchBltMode@gdi32.dll stdcall setuponly';
function StretchBlt(Into: Longword; X, Y, W, H: Longint; From: Longword; FromX, FromY, FromW, FromH: Longint;
  How: Longword): Boolean;
  external 'StretchBlt@gdi32.dll stdcall setuponly';
function AlphaBlend(Into: Longword; X, Y, W, H: Longint; From: Longword; FromX, FromY, FromW, FromH: Longint;
  How: Longword): Boolean;
  external 'AlphaBlend@msimg32.dll stdcall setuponly';
function AddFontResourceEx(FileName: String; Flags, Reserved: Longword): Longint;
  external 'AddFontResourceExW@gdi32.dll stdcall setuponly';

const
  { docs\design.md, as Windows writes colors: blue, green, red. }
  CanvasColor = $0B0A0A;
  TextColor = $F5F4F4;
  MutedColor = $AAA1A1;
  FaintColor = $7A7171;
  TrackColor = $2B2626;
  AccentColor = $47FFE8;
  AccentHotColor = $8AFFF0;
  OnAccentColor = $040D0C;

  { The page at 100 % scaling. It is as wide as the app's window, and the
    logo is where the app has it. }
  PageWidth = 820;
  PageHeight = 560;
  DeskLeft = 130;
  DeskTop = 56;
  DeskWidth = 560;
  DeskHeight = 216;
  { The part of the picture with the iPad (PATCH in assets\draw.py). }
  IpadLeft = 338;
  IpadTop = 22;
  IpadWidth = 196;
  IpadHeight = 158;
  BarWidth = 320;
  BarHeight = 6;
  TextTop = 288;
  ButtonTop = 404;
  ButtonHeight = 46;

  { Shapes are drawn so much larger and made smaller, which smooths them. }
  Finer = 4;
  Halftone = 4;
  CopyPixels = $CC0020;

  FramesEvery = 30;
  { The page says that the app opens for at least so long. }
  DoneFor = 700;
  { By then the app has a window, or something keeps it from opening. }
  AppOpensWithin = 15000;
  { A step without a new word gets one after so long. }
  SlowAfter = 20000;
  { What the files need, with the old ones still there. }
  SpaceNeeded = 400;

  { The app's update window (updater\src), which stands in for this one. Setup
    tells it how far it is. Nobody answers. }
  UpdateWindowClass = 'EternalMonitorUpdating';
  UpdateStep = 32769;
  UpdateProgress = 32770;
  StepAllowed = 1;
  StepFilesInPlace = 2;
  StepDone = 3;

  AppTitle = 'EternalMonitor';

var
  Page: TPanel;
  Logo, Desk, Bar: TBitmapImage;
  Brand, Heading, Line, Version: TNewStaticText;
  MainButton, QuietButton, LanguageButton: TBitmapButton;
  Shortcut: TNewCheckBox;
  { The picture's parts in the right size. }
  EmptyDesk, DarkIpad, LitIpad: TBitmap;

  Shows: TShows;
  Does: TDoes;
  { One of [Languages]. It can be another one than ActiveLanguage. }
  Language: String;
  Unit100: Integer;
  HighContrast, StandsStill: Boolean;

  { Why the second screen doesn't work yet: the name of a text, or nothing. }
  Problem: String;
  { The step's text, and when it began. }
  Step: String;
  StepSince, LastFrame, OpenedAt, SeenAt: Longword;
  { From 0 to 1: what the bar shows, how far the step may take it, and in how
    many milliseconds it gets most of the way. }
  Progress, ProgressGoal, ProgressTakes: Extended;
  IpadThere, IpadLit: Extended;
  DrawnBar, DrawnThere, DrawnLit: Integer;
  HotButton: TBitmapButton;
  Timer: Longword;
  PressNext, StartApp, SaidSlow: Boolean;
  { Setup only has to end now. }
  Leave: Boolean;

function T(const Name: String): String;
begin
  Result := CustomMessage(Name + '_' + Language);
end;

function IsRightToLeft: Boolean;
begin
  Result := Language = 'arabic';
end;

{ Pixels for a length at 100 % scaling. }
function Px(const Length: Integer): Integer;
begin
  Result := (Length * Unit100 + 50) div 100;
end;

function Shade(const Color, InHighContrast: TColor): TColor;
begin
  if HighContrast then
    Result := InHighContrast
  else
    Result := Color;
end;

procedure SetFont(const Font: TFont; const Size: Integer; const Strong: Boolean; const Color: TColor);
begin
  Font.Style := [];
  { Geist has no letters for these. }
  if Language = 'arabic' then
    Font.Name := 'Segoe UI'
  else if Language = 'hindi' then
    Font.Name := 'Nirmala UI'
  else if Language = 'japanese' then
    Font.Name := 'Yu Gothic UI'
  else if Language = 'korean' then
    Font.Name := 'Malgun Gothic'
  else if Language = 'chinesesimplified' then
    Font.Name := 'Microsoft YaHei UI'
  else if Strong then
    Font.Name := 'Geist SemiBold'
  else
    Font.Name := 'Geist Medium';
  if Strong and (Pos('Geist', Font.Name) = 0) then
    Font.Style := [fsBold];
  Font.Height := -Px(Size);
  Font.Color := Color;
end;

{ In a language that runs the other way, left is right. }
procedure Place(const Control: TControl; const X, Y, W, H: Integer);
begin
  if IsRightToLeft then
    Control.SetBounds(Page.Width - X - W, Y, W, H)
  else
    Control.SetBounds(X, Y, W, H);
end;

procedure Say(const Control: TNewStaticText; const Text: String);
begin
  { The window itself keeps the direction Setup started with. }
  Control.ForceLTRReading := not IsRightToLeft;
  if IsRightToLeft and not WizardForm.RightToLeft then
    Control.Caption := #$202B + Text + #$202C
  else
    Control.Caption := Text;
end;

{ ---- Drawing ------------------------------------------------------------- }

procedure Shrink(const From, Into: TBitmap);
begin
  SetStretchBltMode(Into.Canvas.Handle, Halftone);
  StretchBlt(Into.Canvas.Handle, 0, 0, Into.Width, Into.Height,
    From.Canvas.Handle, 0, 0, From.Width, From.Height, CopyPixels);
end;

function Sized(const W, H: Integer; const Color: TColor): TBitmap;
begin
  Result := TBitmap.Create;
  Result.Width := W;
  Result.Height := H;
  Result.Canvas.Brush.Color := Color;
  Result.Canvas.Pen.Color := Color;
  Result.Canvas.Rectangle(0, 0, W, H);
end;

{ One of our pictures at W x H pixels, on the page's color. }
function Picture(const Name: String; const W, H: Integer): TBitmap;
var
  Png: TPngImage;
  Large: TBitmap;
begin
  ExtractTemporaryFile(Name);
  Png := TPngImage.Create;
  try
    Png.LoadFromFile(ExpandConstant('{tmp}\') + Name);
    Large := Sized(Png.Width, Png.Height, Shade(CanvasColor, clWindow));
    try
      Large.Canvas.Draw(0, 0, Png);
      Result := Sized(W, H, CanvasColor);
      Shrink(Large, Result);
    finally
      Large.Free;
    end;
  finally
    Png.Free;
  end;
end;

procedure DrawBar;
var
  Large: TBitmap;
  Filled: Integer;
begin
  Filled := Round(Progress * Bar.Width);
  if Filled = DrawnBar then
    exit;
  DrawnBar := Filled;
  Large := Sized(Bar.Width * Finer, Bar.Height * Finer, Shade(CanvasColor, clWindow));
  try
    Large.Canvas.Pen.Color := Shade(TrackColor, clGrayText);
    Large.Canvas.Brush.Color := Shade(TrackColor, clGrayText);
    Large.Canvas.RoundRect(0, 0, Large.Width, Large.Height, Large.Height, Large.Height);
    if Filled > 0 then begin
      { Never shorter than its round ends. }
      if Filled < Bar.Height then
        Filled := Bar.Height;
      Large.Canvas.Pen.Color := Shade(AccentColor, clHighlight);
      Large.Canvas.Brush.Color := Shade(AccentColor, clHighlight);
      if IsRightToLeft then
        Large.Canvas.RoundRect(Large.Width - Filled * Finer, 0, Large.Width, Large.Height, Large.Height, Large.Height)
      else
        Large.Canvas.RoundRect(0, 0, Filled * Finer, Large.Height, Large.Height, Large.Height);
    end;
    Shrink(Large, Bar.Bitmap);
    Bar.Invalidate;
  finally
    Large.Free;
  end;
end;

procedure BlendIpad(const Ipad: TBitmap; const Strength: Integer);
begin
  AlphaBlend(Desk.Bitmap.Canvas.Handle, Px(IpadLeft), Px(IpadTop), Ipad.Width, Ipad.Height,
    Ipad.Canvas.Handle, 0, 0, Ipad.Width, Ipad.Height, Strength shl 16);
end;

{ The iPad's place is empty at first. Then the iPad comes, and then its picture. }
procedure DrawDesk;
var
  There, Lit: Integer;
begin
  There := Round(IpadThere * 255);
  Lit := Round(IpadLit * 255);
  if (There = DrawnThere) and (Lit = DrawnLit) then
    exit;
  DrawnThere := There;
  DrawnLit := Lit;
  Desk.Bitmap.Canvas.Draw(0, 0, EmptyDesk);
  if There > 0 then
    BlendIpad(DarkIpad, There);
  if Lit > 0 then
    BlendIpad(LitIpad, Lit);
  Desk.Invalidate;
end;

function TextWidth(const Text: String; const Size: Integer): Integer;
var
  Measure: TBitmap;
begin
  Measure := Sized(1, 1, CanvasColor);
  try
    SetFont(Measure.Canvas.Font, Size, False, clWindowText);
    Result := Measure.Canvas.TextWidth(Text);
  finally
    Measure.Free;
  end;
end;

{ Centers the button around X, or ends it at X when it is the one for the language. }
procedure DrawButton(const Button: TBitmapButton; const Text: String; const X, Y: Integer);
var
  Large, Drawn: TBitmap;
  W, H, Edge, Middle: Integer;
  Ink: TColor;
begin
  Drawn := Sized(1, 1, CanvasColor);
  Large := nil;
  try
    if Button = MainButton then begin
      SetFont(Drawn.Canvas.Font, 15, True, Shade(OnAccentColor, clHighlightText));
      W := Drawn.Canvas.TextWidth(Text) + Px(64);
      if W < Px(200) then
        W := Px(200);
      H := Px(ButtonHeight);
    end else begin
      Ink := MutedColor;
      if Button = HotButton then
        Ink := TextColor;
      SetFont(Drawn.Canvas.Font, 13, False, Shade(Ink, clWindowText));
      W := Drawn.Canvas.TextWidth(Text) + Px(24);
      if Button = LanguageButton then
        W := W + Px(16);
      H := Px(32);
    end;

    Large := Sized(W * Finer, H * Finer, Shade(CanvasColor, clWindow));
    if Button = MainButton then begin
      Ink := AccentColor;
      if Button = HotButton then
        Ink := AccentHotColor;
      Large.Canvas.Pen.Color := Shade(Ink, clHighlight);
      Large.Canvas.Brush.Color := Shade(Ink, clHighlight);
      Large.Canvas.RoundRect(0, 0, Large.Width, Large.Height, Px(20) * Finer, Px(20) * Finer);
    end else if Button = LanguageButton then begin
      { An arrow down says that there is a list. }
      Edge := Px(17) * Finer;
      if not IsRightToLeft then
        Edge := Large.Width - Edge;
      Middle := Large.Height div 2;
      Large.Canvas.Pen.Color := Drawn.Canvas.Font.Color;
      Large.Canvas.Pen.Width := Px(6) * Finer div 4;
      Large.Canvas.MoveTo(Edge - Px(4) * Finer, Middle - Px(2) * Finer);
      Large.Canvas.LineTo(Edge, Middle + Px(2) * Finer);
      Large.Canvas.LineTo(Edge + Px(4) * Finer, Middle - Px(2) * Finer);
    end;

    Drawn.Width := W;
    Drawn.Height := H;
    Shrink(Large, Drawn);
    Drawn.Canvas.Brush.Style := bsClear;
    Middle := (H - Drawn.Canvas.TextHeight(Text)) div 2;
    if Button <> LanguageButton then
      Edge := (W - Drawn.Canvas.TextWidth(Text)) div 2
    else if IsRightToLeft then
      Edge := Px(28)
    else
      Edge := Px(12);
    Drawn.Canvas.TextOut(Edge, Middle, Text);

    Button.Caption := Text;
    Button.Bitmap := Drawn;
    { It keeps two pixels around the picture to show that it has the focus. }
    if Button = LanguageButton then
      Place(Button, X - W - 2, Y - 2, W + 4, H + 4)
    else
      Place(Button, X - W div 2 - 2, Y - 2, W + 4, H + 4);
  finally
    Drawn.Free;
    if Large <> nil then
      Large.Free;
  end;
end;

{ ---- The page ------------------------------------------------------------ }

function LanguageName(const Name: String): String;
begin
  case Name of
    'spanish': Result := 'Español';
    'arabic': Result := 'العربية';
    'chinesesimplified': Result := '简体中文';
    'hindi': Result := 'हिन्दी';
    'russian': Result := 'Русский';
    'japanese': Result := '日本語';
    'brazilianportuguese': Result := 'Português (Brasil)';
    'french': Result := 'Français';
    'german': Result := 'Deutsch';
    'korean': Result := '한국어';
  else
    Result := 'English';
  end;
end;

{ One of [Languages] by its place in the list, or nothing after the last one. }
function LanguageAt(const Index: Integer): String;
begin
  case Index of
    0: Result := 'english';
    1: Result := 'spanish';
    2: Result := 'arabic';
    3: Result := 'chinesesimplified';
    4: Result := 'hindi';
    5: Result := 'russian';
    6: Result := 'japanese';
    7: Result := 'brazilianportuguese';
    8: Result := 'french';
    9: Result := 'german';
    10: Result := 'korean';
  else
    Result := '';
  end;
end;

{ The app's code for the language on the page (i18n::Lang), for language.txt. }
function AppLanguageCode: String;
begin
  Result := T('AppLanguageCode');
end;

{ What the page's texts begin with for what this Setup does. }
function Doing: String;
begin
  case Does of
    doUpdate: Result := 'Update';
    doRepair: Result := 'Repair';
    doGoBack: Result := 'Older';
  else
    Result := 'Fresh';
  end;
end;

function StepText: String;
begin
  if (Step <> 'StepDriver') and (GetTickCount - StepSince >= SlowAfter) then
    Result := T('StepSlow')
  else
    Result := T(Step);
end;

procedure ShowPage;
var
  Title, Text, MainText, QuietText: String;
  Middle, Y, W: Integer;
begin
  Title := '';
  Text := '';
  MainText := '';
  QuietText := '';
  case Shows of
    shHome: begin
      Title := T(Doing + 'Title');
      Text := FmtMessage(T(Doing + 'Line'), ['{#AppVersion}']);
      MainText := FmtMessage(T(Doing + 'Button'), ['{#AppVersion}']);
    end;
    shNoSpace: begin
      Title := T('SpaceTitle');
      Text := FmtMessage(T('SpaceLine'), [IntToStr(SpaceNeeded), ExtractFileDrive(WizardDirValue)]);
      MainText := T('TryAgainButton');
    end;
    shWorking: begin
      Title := FmtMessage(T(Doing + 'Work'), ['{#AppVersion}']);
      Text := StepText;
      { Halfway through an update neither the old nor the new one would work. }
      if (Does = doInstall) and WizardForm.CancelButton.Enabled then
        QuietText := T('CancelButton');
    end;
    shOpening: begin
      Title := T('DoneTitle');
      Text := T('DoneLine');
    end;
    shReady: begin
      Title := T('DoneTitle');
      Text := T('ReadyLine');
      MainText := T('OpenButton');
    end;
    shProblem: begin
      Title := T('ProblemTitle');
      Text := T(Problem);
      case Problem of
        'ProblemNotAllowed': MainText := T('TryAgainButton');
        'ProblemRestart': MainText := T('CloseButton');
      else
        MainText := T('SettingsButton');
      end;
      QuietText := T('OpenWithout');
    end;
    shRestart: begin
      Title := T('RestartTitle');
      Text := T('RestartLine');
      MainText := T('RestartButton');
      QuietText := T('LaterButton');
    end;
    shBlocked: begin
      Title := T('BlockedTitle');
      Text := T('BlockedLine');
      MainText := T('CloseButton');
    end;
  end;

  WizardForm.Caption := T('Caption');
  Middle := Page.Width div 2;

  Place(Logo, Px(28), Px(13), Logo.Width, Logo.Height);
  SetFont(Brand.Font, 14, False, Shade(MutedColor, clWindowText));
  Place(Brand, Px(57), Logo.Top + (Logo.Height - Brand.Height) div 2, Brand.Width, Brand.Height);
  SetFont(Version.Font, 12, False, Shade(FaintColor, clWindowText));
  Place(Version, Px(28), Page.Height - Px(20) - Version.Height, Version.Width, Version.Height);

  SetFont(Heading.Font, 26, True, Shade(TextColor, clWindowText));
  Say(Heading, Title);
  Heading.SetBounds(Px(60), Px(TextTop), Page.Width - Px(120), Px(34));
  Heading.AdjustHeight;
  Y := Heading.Top + Heading.Height + Px(8);

  Bar.Visible := (Shows = shWorking) or (Shows = shOpening);
  if Bar.Visible then begin
    Bar.SetBounds(Middle - Bar.Width div 2, Y + Px(14), Bar.Width, Bar.Height);
    Y := Bar.Top + Bar.Height + Px(14);
  end;
  SetFont(Line.Font, 14, False, Shade(MutedColor, clWindowText));
  Say(Line, Text);
  Line.SetBounds(Px(130), Y, Page.Width - Px(260), Px(20));
  Line.AdjustHeight;

  Y := Px(ButtonTop);
  MainButton.Visible := MainText <> '';
  if MainButton.Visible then begin
    DrawButton(MainButton, MainText, Middle, Y);
    Y := Y + Px(ButtonHeight) + Px(12);
  end;
  QuietButton.Visible := QuietText <> '';
  if QuietButton.Visible then
    DrawButton(QuietButton, QuietText, Middle, Y);

  LanguageButton.Visible := (Shows = shHome) or (Shows = shNoSpace);
  if LanguageButton.Visible then
    DrawButton(LanguageButton, LanguageName(Language), Page.Width - Px(16), Px(8));

  Shortcut.Visible := (Shows = shHome) and (Does = doInstall);
  if Shortcut.Visible then begin
    SetFont(Shortcut.Font, 13, False, Shade(MutedColor, clWindowText));
    Shortcut.Caption := T('Shortcut');
    { The box, and what it says. }
    W := Px(26) + TextWidth(Shortcut.Caption, 13);
    Place(Shortcut, Middle - W div 2, Y + Px(4), W, Px(24));
  end;

  { It is behind the page. Enter presses it. }
  WizardForm.CancelButton.Default := Shows = shBlocked;
end;

procedure Announce(const Control: TNewStaticText);
begin
  { EVENT_SYSTEM_ALERT for OBJID_CLIENT: Narrator reads the text once. }
  NotifyWinEvent(2, Control.Handle, -4, 0);
end;

procedure Turn(const Next: TShows);
begin
  Shows := Next;
  ShowPage;
  Announce(Heading);
end;

{ The bar goes on to Goal and gets most of the way in Takes milliseconds. A
  step that ends early lets the bar catch up, one that takes longer never
  makes it stand still. }
procedure Begins(const Name: String; const Goal: Extended; const Takes: Integer);
begin
  ProgressGoal := Goal;
  ProgressTakes := Takes;
  if Name = Step then
    exit;
  Step := Name;
  StepSince := GetTickCount;
  SaidSlow := False;
  Say(Line, StepText);
  Line.AdjustHeight;
  { Some steps wait for something without letting anything be drawn. }
  Line.Update;
  Announce(Line);
end;

procedure PickLanguage(Sender: TObject);
var
  Menu, Flags: Longword;
  Spot: TSpot;
  Index: Integer;
begin
  Menu := CreatePopupMenu;
  try
    Index := 0;
    while LanguageAt(Index) <> '' do begin
      Flags := 0;
      if LanguageAt(Index) = Language then
        { MF_CHECKED }
        Flags := 8;
      AppendMenu(Menu, Flags, Index + 1, LanguageName(LanguageAt(Index)));
      Index := Index + 1;
    end;
    { TPM_RETURNCMD, and TPM_RIGHTALIGN where the button is on the right. }
    Flags := $100;
    Spot.X := 0;
    Spot.Y := LanguageButton.Height;
    if not IsRightToLeft then begin
      Flags := Flags or 8;
      Spot.X := LanguageButton.Width;
    end;
    ClientToScreen(LanguageButton.Handle, Spot);
    Index := TrackPopupMenu(Menu, Flags, Spot.X, Spot.Y, 0, WizardForm.Handle, 0);
  finally
    DestroyMenu(Menu);
  end;
  if Index > 0 then begin
    Language := LanguageAt(Index - 1);
    ShowPage;
  end;
end;

procedure PressMain(Sender: TObject);
begin
  if Shows = shBlocked then
    WizardForm.CancelButton.OnClick(WizardForm.CancelButton)
  else
    WizardForm.NextButton.OnClick(WizardForm.NextButton);
end;

{ The app starts as the person at the screen, never as administrator. }
procedure OpenApp;
var
  Error: Integer;
begin
  AllowSetForegroundWindow($FFFFFFFF);
  if not ExecAsOriginalUser(ExpandConstant('{app}\EternalMonitor-host.exe'), '', '', SW_SHOWNORMAL, ewNoWait, Error) then
    Log('The app could not be opened: ' + SysErrorMessage(Error));
end;

procedure PressQuiet(Sender: TObject);
begin
  case Shows of
    shWorking: WizardForm.CancelButton.OnClick(WizardForm.CancelButton);
    shProblem: begin
      OpenApp;
      Leave := True;
      PressNext := True;
    end;
    shRestart: begin
      WizardForm.NoRadio.Checked := True;
      PressNext := True;
    end;
  end;
end;

{ The app's window: a folder with the app's name can be open, too. }
function AppIsThere: Boolean;
var
  Window: Longword;
  Name: String;
  Length: Integer;
begin
  Result := False;
  Window := FindWindowEx(0, 0, 0, AppTitle);
  while (Window <> 0) and not Result do begin
    Name := StringOfChar(' ', 64);
    Length := GetClassName(Window, Name, 64);
    Result := IsWindowVisible(Window) and (Copy(Name, 1, Length) <> 'CabinetWClass');
    if not Result then
      Window := FindWindowEx(0, Window, 0, AppTitle);
  end;
end;

{ Tells the app's update window, which can be gone at any time. }
procedure Tell(const What, Value: Integer);
var
  Window: HWND;
begin
  if not WizardSilent then
    exit;
  Window := FindWindowByClassName(UpdateWindowClass);
  if Window <> 0 then
    PostMessage(Window, What, Value, 0);
end;

{ ---- What moves ---------------------------------------------------------- }

{ Between nothing and all of it. }
function Part(const Value: Extended): Extended;
begin
  Result := Value;
  if Result < 0 then
    Result := 0
  else if Result > 1 then
    Result := 1;
end;

{ From From toward Goal: most of the way in Takes milliseconds. }
function Closer(const From, Goal, Takes, Passed: Extended): Extended;
begin
  if StandsStill then
    Result := Goal
  else
    Result := From + (Goal - From) * Part(Passed * 2.5 / Takes);
end;

function IsUnderMouse(const Button: TBitmapButton): Boolean;
var
  Mouse, Corner: TSpot;
begin
  Result := False;
  if not Button.Visible or not GetCursorPos(Mouse) then
    exit;
  Corner.X := 0;
  Corner.Y := 0;
  ClientToScreen(Button.Handle, Corner);
  Result := (Mouse.X >= Corner.X) and (Mouse.X < Corner.X + Button.Width) and
    (Mouse.Y >= Corner.Y) and (Mouse.Y < Corner.Y + Button.Height);
end;

procedure Redraw(const Button: TBitmapButton);
begin
  if (Button = nil) or not Button.Visible then
    exit;
  if Button = LanguageButton then
    DrawButton(Button, Button.Caption, Page.Width - Px(16), Button.Top + 2)
  else
    DrawButton(Button, Button.Caption, Page.Width div 2, Button.Top + 2);
end;

procedure Hover;
var
  Hot, Cold: TBitmapButton;
begin
  Hot := nil;
  if WizardForm.Active then begin
    if IsUnderMouse(MainButton) then
      Hot := MainButton
    else if IsUnderMouse(QuietButton) then
      Hot := QuietButton
    else if IsUnderMouse(LanguageButton) then
      Hot := LanguageButton;
  end;
  if Hot = HotButton then
    exit;
  Cold := HotButton;
  HotButton := Hot;
  Redraw(Cold);
  Redraw(Hot);
end;

procedure NextFrame(Window, Message, Id, Time: Longword);
var
  Passed: Longword;
  There, Lit: Extended;
begin
  Passed := GetTickCount - LastFrame;
  LastFrame := GetTickCount;

  if Shows = shWorking then begin
    { [Run] names its steps in StatusMsg. }
    case WizardForm.StatusLabel.Caption of
      'driver': Begins('StepDriver', 0.85, 9000);
      'display': Begins('StepDisplay', 0.98, 6000);
    end;
    if (Step <> 'StepDriver') and not SaidSlow and (GetTickCount - StepSince >= SlowAfter) then begin
      SaidSlow := True;
      Say(Line, StepText);
      Announce(Line);
    end;
    Progress := Closer(Progress, ProgressGoal, ProgressTakes, Passed);
  end else if Shows = shOpening then
    Progress := Closer(Progress, 1, 300, Passed);
  DrawBar;

  { Before an install nothing is there. Then the iPad comes, and then its picture. }
  There := 1;
  Lit := 1;
  if (Shows = shHome) or (Shows = shNoSpace) or (Shows = shBlocked) then begin
    if Does = doInstall then begin
      There := 0;
      Lit := 0;
    end;
  end else if Shows = shWorking then begin
    if Does = doInstall then
      There := Part(Progress * 2);
    Lit := Part(Progress * 2 - 1);
  end else if Shows = shProblem then
    Lit := 0;
  IpadThere := Closer(IpadThere, There, 300, Passed);
  IpadLit := Closer(IpadLit, Lit, 300, Passed);
  DrawDesk;

  Hover;
  { The wizard gives the focus to its own button behind the page. }
  if WizardForm.NextButton.Focused then
    if MainButton.CanFocus then
      WizardForm.ActiveControl := MainButton
    else if QuietButton.CanFocus then
      WizardForm.ActiveControl := QuietButton;

  if StartApp then begin
    StartApp := False;
    OpenApp;
    OpenedAt := GetTickCount;
  end else if ((Shows = shOpening) or (Shows = shReady)) and (OpenedAt <> 0) then begin
    if (SeenAt = 0) and AppIsThere then
      SeenAt := GetTickCount;
    if (SeenAt <> 0) and (GetTickCount - OpenedAt >= DoneFor) then
      PressNext := True
    else if (Shows = shOpening) and (GetTickCount - OpenedAt >= AppOpensWithin) then
      Turn(shReady);
  end;

  if PressNext then begin
    PressNext := False;
    WizardForm.NextButton.OnClick(WizardForm.NextButton);
  end;
end;

{ ---- What the wizard says ------------------------------------------------ }

{ The numbers of a version for comparing: 0.4.0-beta.20261224.223 comes after
  0.3.9 and before 0.4.0. }
function VersionPart(Text: String; const Index: Integer): Int64;
var
  Count: Integer;
  Rest: String;
begin
  { Three numbers, then the day and the run of a Beta. A version without them is final. }
  StringChangeEx(Text, '-beta', '', True);
  Rest := Text;
  Count := 0;
  while (Count < Index) and (Rest <> '') do begin
    if Pos('.', Rest) = 0 then
      Rest := ''
    else
      Rest := Copy(Rest, Pos('.', Rest) + 1, Length(Rest));
    Count := Count + 1;
  end;
  if Pos('.', Rest) > 0 then
    Rest := Copy(Rest, 1, Pos('.', Rest) - 1);
  if Rest <> '' then
    Result := StrToInt64Def(Rest, 0)
  else if Index < 3 then
    Result := 0
  else
    Result := 99999999;
end;

function WhatItDoes: TDoes;
var
  Installed: String;
  Index: Integer;
  Theirs, Ours: Int64;
begin
  Result := doInstall;
  if not RegQueryStringValue(HKA, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\' +
      ExpandConstant('{#SetupSetting("AppId")}') + '_is1', 'DisplayVersion', Installed) then
    exit;
  Result := doRepair;
  for Index := 0 to 4 do begin
    Theirs := VersionPart(Installed, Index);
    Ours := VersionPart('{#AppVersion}', Index);
    if Theirs <> Ours then begin
      if Theirs < Ours then
        Result := doUpdate
      else
        Result := doGoBack;
      exit;
    end;
  end;
end;

{ Windows' language, or the one that was picked for the app that is there. }
procedure ChooseLanguage;
var
  Index: Integer;
  Saved: AnsiString;
begin
  Language := ActiveLanguage;
  if (Does = doInstall) or not LoadStringFromFile(AddBackslash(WizardDirValue) + 'language.txt', Saved) then
    exit;
  Index := 0;
  while LanguageAt(Index) <> '' do begin
    if CustomMessage('AppLanguageCode_' + LanguageAt(Index)) = Trim(String(Saved)) then
      Language := LanguageAt(Index);
    Index := Index + 1;
  end;
end;

{ As large as Windows' scaling says, and always within the screen. }
procedure Measure;
var
  Area: TEdges;
  Room: Integer;
begin
  Unit100 := (GetDpiForSystem * 100) div 96;
  { SPI_GETWORKAREA. The title bar needs 40. }
  if ReadWorkArea($30, 0, Area, 0) then begin
    Room := ((Area.Bottom - Area.Top) * 100) div (PageHeight + 40);
    if Room < Unit100 then
      Unit100 := Room;
    Room := ((Area.Right - Area.Left) * 100) div (PageWidth + 20);
    if Room < Unit100 then
      Unit100 := Room;
  end;
end;

procedure ReadHowWindowsLooks;
var
  Contrast: TContrast;
  Moves: Longword;
begin
  { SPI_GETHIGHCONTRAST, HCF_HIGHCONTRASTON. }
  Contrast.Size := 12;
  HighContrast := ReadContrast($42, 12, Contrast, 0) and (Contrast.Flags and 1 <> 0);
  { SPI_GETCLIENTAREAANIMATION }
  Moves := 1;
  StandsStill := ReadSwitch($1042, 0, Moves, 0) and (Moves = 0);
end;

{ The page's own colors, whatever style Setup has. }
procedure Bare(const Control: TControl);
begin
  Control.StyleElements := [];
end;

function AddText: TNewStaticText;
begin
  Result := TNewStaticText.Create(WizardForm);
  Bare(Result);
  Result.AutoSize := False;
  Result.WordWrap := True;
  Result.ShowAccelChar := False;
  Result.Alignment := taCenter;
  Result.Color := Shade(CanvasColor, clWindow);
  Result.Parent := Page;
end;

function AddButton(const Press: TNotifyEvent): TBitmapButton;
begin
  Result := TBitmapButton.Create(WizardForm);
  Bare(Result);
  Result.Cursor := crHand;
  Result.OnClick := Press;
  Result.Visible := False;
  Result.Parent := Page;
end;

procedure MakePage;
var
  Color: Longword;
begin
  WizardForm.FlipControlsOnShow := False;
  WizardForm.ClientWidth := Px(PageWidth);
  WizardForm.ClientHeight := Px(PageHeight);
  { DWMWA_CAPTION_COLOR, from Windows 11 on. }
  Color := CanvasColor;
  if not HighContrast then
    DwmSetWindowAttribute(WizardForm.Handle, 35, Color, 4);

  Page := TPanel.Create(WizardForm);
  Bare(Page);
  Page.BevelOuter := bvNone;
  Page.ParentBackground := False;
  Page.Color := Shade(CanvasColor, clWindow);
  Page.Parent := WizardForm;
  Page.SetBounds(0, 0, WizardForm.ClientWidth, WizardForm.ClientHeight);

  { The wizard's own page and buttons are behind it: the buttons still answer
    to Enter and Escape. }
  WizardForm.OuterNotebook.Visible := False;
  WizardForm.Bevel.Visible := False;
  WizardForm.NextButton.TabStop := False;
  WizardForm.CancelButton.TabStop := False;
  WizardForm.BackButton.TabStop := False;
  Page.BringToFront;

  Logo := TBitmapImage.Create(WizardForm);
  Bare(Logo);
  Logo.Parent := Page;
  Logo.SetBounds(0, 0, Px(24), Px(24));
  Logo.Bitmap := Picture('icon_256.png', Logo.Width, Logo.Height);

  Brand := AddText;
  Brand.WordWrap := False;
  Brand.Alignment := taLeftJustify;
  SetFont(Brand.Font, 14, False, clWindowText);
  Brand.AutoSize := True;
  Brand.Caption := AppTitle;

  Desk := TBitmapImage.Create(WizardForm);
  Bare(Desk);
  Desk.Parent := Page;
  Desk.SetBounds(Px(DeskLeft), Px(DeskTop), Px(DeskWidth), Px(DeskHeight));
  Desk.Bitmap := Sized(Desk.Width, Desk.Height, CanvasColor);
  Desk.Visible := not HighContrast;
  EmptyDesk := Picture('desk.png', Desk.Width, Desk.Height);
  DarkIpad := Picture('ipad-dark.png', Px(IpadWidth), Px(IpadHeight));
  LitIpad := Picture('ipad-second.png', Px(IpadWidth), Px(IpadHeight));
  DrawnThere := -1;

  Heading := AddText;
  Bar := TBitmapImage.Create(WizardForm);
  Bare(Bar);
  Bar.Parent := Page;
  Bar.SetBounds(0, 0, Px(BarWidth), Px(BarHeight));
  Bar.Bitmap := Sized(Bar.Width, Bar.Height, CanvasColor);
  DrawnBar := -1;
  Line := AddText;

  MainButton := AddButton(@PressMain);
  Shortcut := TNewCheckBox.Create(WizardForm);
  Shortcut.Parent := Page;
  Shortcut.Checked := WizardIsTaskSelected('desktopicon');
  QuietButton := AddButton(@PressQuiet);
  LanguageButton := AddButton(@PickLanguage);

  Version := AddText;
  Version.WordWrap := False;
  Version.Alignment := taLeftJustify;
  SetFont(Version.Font, 12, False, clWindowText);
  Version.AutoSize := True;
  Version.Caption := '{#AppVersion}';
end;

{ The app's own update window is there instead: this one never appears. }
procedure StayOutOfSight;
begin
  WizardForm.CenterOnShow := False;
  WizardForm.Left := -32000;
  WizardForm.Top := -32000;
end;

procedure InitializeWizard;
begin
  Tell(UpdateStep, StepAllowed);
  { FR_PRIVATE: nobody else sees them, and they go with Setup. }
  ExtractTemporaryFile('Geist-Medium.ttf');
  ExtractTemporaryFile('Geist-SemiBold.ttf');
  AddFontResourceEx(ExpandConstant('{tmp}\Geist-Medium.ttf'), $10, 0);
  AddFontResourceEx(ExpandConstant('{tmp}\Geist-SemiBold.ttf'), $10, 0);

  Measure;
  ReadHowWindowsLooks;
  Does := WhatItDoes;
  ChooseLanguage;
  MakePage;
  Shows := shHome;
  if Does <> doInstall then begin
    IpadThere := 1;
    IpadLit := 1;
  end;
  if WizardSilent then begin
    Shows := shWorking;
    Step := 'StepFiles';
    StepSince := GetTickCount;
    ProgressTakes := 1000;
  end;
  ShowPage;
  DrawDesk;
  DrawBar;
  if WizardSilent and (FindWindowByClassName(UpdateWindowClass) <> 0) then
    StayOutOfSight;

  LastFrame := GetTickCount;
  Timer := SetTimer(0, 0, FramesEvery, CreateCallback(@NextFrame));
end;

{ Everything is on the first page. }
function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := PageID = wpSelectTasks;
  if Result and not WizardSilent and (Does = doInstall) then
    if Shortcut.Checked then
      WizardSelectTasks('desktopicon')
    else
      WizardSelectTasks('!desktopicon');
end;

function HasSpace: Boolean;
var
  Free, Total: Int64;
begin
  Result := not GetSpaceOnDisk64(ExtractFileDrive(WizardDirValue), Free, Total) or
    (Free >= Int64(SpaceNeeded) * 1024 * 1024);
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  Error: Integer;
begin
  Result := True;
  if WizardSilent then
    exit;
  if (CurPageID = wpWelcome) and LanguageButton.Focused then begin
    { Enter, with the focus on the languages. }
    PickLanguage(nil);
    Result := False;
  end else if CurPageID = wpWelcome then begin
    Result := HasSpace;
    if not Result then
      Turn(shNoSpace);
  end else if (CurPageID = wpFinished) and not Leave then begin
    case Shows of
      shReady:
        if SeenAt = 0 then
          OpenApp;
      shRestart: WizardForm.YesRadio.Checked := True;
      shProblem:
        case Problem of
          'ProblemNotAllowed':
            { As the person at the screen: Windows asks again, and the app opens as them. }
            ShellExecAsOriginalUser('', ExpandConstant('{srcexe}'), '', '', SW_SHOWNORMAL, ewNoWait, Error);
          'ProblemOtherApp', 'ProblemFilesMissing':
            ShellExecAsOriginalUser('', 'ms-settings:appsfeatures', '', '', SW_SHOWNORMAL, ewNoWait, Error);
        end;
    end;
  end;
end;

procedure CancelButtonClick(CurPageID: Integer; var Cancel, Confirm: Boolean);
begin
  if WizardSilent then
    exit;
  { Before anything happened there is nothing to ask. }
  Confirm := False;
  if CurPageID = wpInstalling then
    Cancel := MsgBox(T('StopQuestion'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  case CurPageID of
    wpPreparing:
      if WizardForm.PreparingMemo.Visible then
        { The app is open. It closes, as the first page says, without a page of its own. }
        PressNext := not WizardSilent
      else if WizardForm.PreparingLabel.Visible then
        Turn(shBlocked);
    wpInstalling: begin
      if Does <> doInstall then
        { Halfway through, neither the old nor the new one would work. }
        WizardForm.CancelButton.Enabled := False;
      if Shows <> shWorking then
        Turn(shWorking);
    end;
    wpFinished:
      if WizardSilent then
        exit
      else if WizardForm.YesRadio.Visible then
        Turn(shRestart)
      else if Problem <> '' then
        Turn(shProblem)
      else begin
        Turn(shOpening);
        StartApp := True;
      end;
  end;
end;

procedure CurInstallProgressChanged(CurProgress, MaxProgress: Integer);
var
  Copied: Extended;
begin
  if MaxProgress <= 0 then
    exit;
  Copied := CurProgress;
  Copied := Copied / MaxProgress;
  Tell(UpdateProgress, Round(Copied * 1000));
  Begins('StepFiles', 0.55 * Copied, 400);
end;

{ Before the files: closing the app can take a while, and nothing is drawn meanwhile. }
procedure BeginFiles;
begin
  if WizardSilent and (FindWindowByClassName(UpdateWindowClass) <> 0) then
    WizardForm.Visible := False;
  if WizardForm.PreparingMemo.Visible then
    Begins('StepClosing', 0.05, 2000)
  else
    Begins('StepFiles', 0.05, 2000);
end;

{ After the files, before the first of the steps in [Run]. }
procedure FilesAreThere;
begin
  Tell(UpdateStep, StepFilesInPlace);
  { It can no longer be cancelled. }
  QuietButton.Visible := False;
  Begins('StepFirewall', 0.62, 1500);
end;

procedure DeinitializeSetup;
begin
  if Timer <> 0 then
    KillTimer(0, Timer);
end;
