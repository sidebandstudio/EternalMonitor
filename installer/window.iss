; Setup's window: one page that stays from the first question until the app is
; there (docs/design.md has the look, texts.iss the words, assets\draw.py the
; logo's light). Inno Setup still does all the work behind it: the page only covers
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
function GetWindowLong(Window: Longword; Index: Longint): Longint;
  external 'GetWindowLongW@user32.dll stdcall setuponly';
function SetWindowLong(Window: Longword; Index, Value: Longint): Longint;
  external 'SetWindowLongW@user32.dll stdcall setuponly';
function GetTickCount: Longword;
  external 'GetTickCount@kernel32.dll stdcall setuponly';
function GetDpiForSystem: Longword;
  external 'GetDpiForSystem@user32.dll stdcall setuponly';
function ReadWorkArea(Action, Param: Longword; var Area: TEdges; Update: Longword): Boolean;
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
function IsWindowEnabled(Window: Longword): Boolean;
  external 'IsWindowEnabled@user32.dll stdcall setuponly';
function EnableWindow(Window: Longword; Yes: Boolean): Boolean;
  external 'EnableWindow@user32.dll stdcall setuponly';
function GetLastActivePopup(Window: Longword): Longword;
  external 'GetLastActivePopup@user32.dll stdcall setuponly';
function GetCapture: Longword;
  external 'GetCapture@user32.dll stdcall setuponly';
function GetTopWindow(Parent: Longword): Longword;
  external 'GetTopWindow@user32.dll stdcall setuponly';
function NextWindow(Window, Command: Longword): Longword;
  external 'GetWindow@user32.dll stdcall setuponly';
function GetWindowText(Window: Longword; Text: String; Size: Longint): Longint;
  external 'GetWindowTextW@user32.dll stdcall setuponly';
function GetWindowThreadProcessId(Window: Longword; var Process: Longword): Longword;
  external 'GetWindowThreadProcessId@user32.dll stdcall setuponly';
function GetForegroundWindow: Longword;
  external 'GetForegroundWindow@user32.dll stdcall setuponly';
function SetForegroundWindow(Window: Longword): Boolean;
  external 'SetForegroundWindow@user32.dll stdcall setuponly';
function SetWindowPos(Window, After: Longword; X, Y, W, H: Longint; Flags: Longword): Boolean;
  external 'SetWindowPos@user32.dll stdcall setuponly';
function ShowWindow(Window: Longword; How: Longint): Boolean;
  external 'ShowWindow@user32.dll stdcall setuponly';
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

  { The page at 100 % scaling. }
  PageWidth = 700;
  PageHeight = 456;
  PictureHeight = 250;
  LogoTop = 22;
  LogoSize = 104;
  TitleTop = 148;
  { The button is here, and turns into the bar. }
  ActionTop = 252;
  ActionWidth = 340;
  ActionHeight = 58;
  ButtonWidth = 216;
  BarTop = 6;
  BarHeight = 7;
  { From the bottom to the advice for Windows' question, which leaves the lowest
    150 of the page free when both are in the middle of the screen. }
  AdviceBottom = 28;
  { Around each button, for the ring that shows the focus. }
  Halo = 5;
  { From the edges to the shortcut and the languages. }
  Margin = 24;

  { Shapes are drawn so much larger and made smaller, which smooths them. }
  Finer = 4;
  Halftone = 4;
  CopyPixels = $CC0020;

  FramesEvery = 15;
  { The button becomes the bar in so many milliseconds. }
  TurnTakes = 240;
  { From then on there is room for the words under it. }
  WordsFrom = 0.8;
  { The advice comes and goes in so many milliseconds. }
  AdviceTakes = 200;
  { The bar is full for at least so long. }
  DoneFor = 600;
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
  { From here to the next step Windows may ask about a driver. The update window
    says so. That of 0.4.0 up to Beta 235 doesn't know this step. }
  StepMayAsk = 4;
  { By then it has said so. And how often Setup looks for the question. }
  SaysSoWithin = 700;
  LookEvery = 250;

  AppTitle = 'EternalMonitor';

var
  Page: TPanel;
  Light, Bar, Tick: TBitmapImage;
  { The title, what is below it, what is below the bar, and what to choose
    when Windows asks. }
  Heading, Line, Now, Advice: TNewStaticText;
  MainButton, QuietButton, LanguageButton: TBitmapButton;
  Shortcut: TNewCheckBox;
  { In front of the box Windows draws. }
  TickArea: TPanel;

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
  { From 0, the button, to 1, the bar. }
  Turned: Extended;
  { From 0 to 1: how much of the advice can be seen. }
  Advised: Extended;
  DrawnBar, DrawnTurn: Integer;
  HotButton: TBitmapButton;
  Timer: Longword;
  PressNext, StartApp, SaidSlow: Boolean;
  { The button is on its way to the bar. After that the installation begins. }
  Starting: Boolean;
  { Where the button or the bar is. }
  ActionY: Integer;
  { Nobody sees the window before it is drawn. }
  Hidden, StaysHidden: Boolean;
  { Somebody uses the keyboard, so the ring shows. RingOn is where it is. }
  ByKeyboard: Boolean;
  RingOn: TWinControl;
  { Setup only has to end now. }
  Leave: Boolean;
  { Windows may ask about the driver, since AsksSince. The app's update window
    says so. The windows that were there before, and what that one said. }
  Asks, SaysSo: Boolean;
  AsksSince, LookedAt: Longword;
  WereThere: array of Longword;
  UpdateWindowSaid: String;
  { The app's update window, when this one took its place. }
  InPlaceOf: Longword;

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

procedure CopyFont(const From, Into: TFont);
begin
  Into.Name := From.Name;
  Into.Style := From.Style;
  Into.Height := From.Height;
end;

{ In a language that runs the other way, left is right. }
procedure Place(const Control: TControl; const X, Y, W, H: Integer);
begin
  if IsRightToLeft then
    Control.SetBounds(Page.Width - X - W, Y, W, H)
  else
    Control.SetBounds(X, Y, W, H);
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

{ One of our pictures, as large as the control. }
procedure ShowPicture(const Image: TBitmapImage; const Name: String);
var
  Png: TPngImage;
begin
  ExtractTemporaryFile(Name);
  Png := TPngImage.Create;
  try
    Png.LoadFromFile(ExpandConstant('{tmp}\') + Name);
    Image.Stretch := True;
    Image.PngImage := Png;
  finally
    Png.Free;
  end;
end;

{ Between two colors: 0 is From, 1 is Into. }
function Mixed(const From, Into: TColor; const Amount: Extended): TColor;
var
  Index, Shift: Integer;
  A, B: Extended;
begin
  Result := 0;
  for Index := 0 to 2 do begin
    Shift := Index * 8;
    A := (From shr Shift) and 255;
    B := (Into shr Shift) and 255;
    Result := Result or (Round(A + (B - A) * Amount) shl Shift);
  end;
end;

function Between(const From, Into: Integer; const Amount: Extended): Integer;
begin
  Result := Round(From + (Into - From) * Amount);
end;

procedure RoundBox(const Large: TBitmap; const Color: TColor; const X, Y, W, H, Corner: Integer);
begin
  Large.Canvas.Pen.Color := Color;
  Large.Canvas.Brush.Color := Color;
  Large.Canvas.RoundRect(X, Y, X + W, Y + H, Corner, Corner);
end;

{ The button's shape on its way to the bar, and then what the bar shows. }
procedure DrawBar;
var
  Large: TBitmap;
  Filled, Turn, W, H, Y, X: Integer;
  Way: Extended;
begin
  if not Bar.Visible then
    exit;
  Filled := Round(Progress * Bar.Width);
  Turn := Round(Turned * 1000);
  if (Filled = DrawnBar) and (Turn = DrawnTurn) then
    exit;
  DrawnBar := Filled;
  DrawnTurn := Turn;
  Large := Sized(Bar.Width * Finer, Bar.Height * Finer, Shade(CanvasColor, clWindow));
  try
    if Turn < 1000 then begin
      { Slow, fast, slow. }
      Way := Turned * Turned * (3 - 2 * Turned);
      W := Between(Px(ButtonWidth) * Finer, Large.Width, Way);
      H := Between(Large.Height, Px(BarHeight) * Finer, Way);
      Y := Between(0, Px(BarTop) * Finer, Way);
      X := (Large.Width - W) div 2;
      Filled := Between(Px(24) * Finer, H, Way);
      if HighContrast then
        RoundBox(Large, clHighlight, X, Y, W, H, Filled)
      else
        RoundBox(Large, Mixed(AccentColor, TrackColor, Way), X, Y, W, H, Filled);
    end else begin
      Y := Px(BarTop) * Finer;
      H := Px(BarHeight) * Finer;
      RoundBox(Large, Shade(TrackColor, clGrayText), 0, Y, Large.Width, H, H);
      if Filled > 0 then begin
        W := Filled * Finer;
        { Never shorter than its round ends. }
        if W < H then
          W := H;
        X := 0;
        if IsRightToLeft then
          X := Large.Width - W;
        RoundBox(Large, Shade(AccentColor, clHighlight), X, Y, W, H, H);
      end;
    end;
    Shrink(Large, Bar.Bitmap);
    Bar.Invalidate;
  finally
    Large.Free;
  end;
end;

{ The shortcut's box and text, in front of the ones Windows draws. }
procedure DrawTick;
var
  Large, Drawn: TBitmap;
  Text: String;
  Whole, Side, X, Y, W: Integer;
begin
  Text := T('Shortcut');
  Whole := Px(18 + 2 * Halo);
  Drawn := Sized(1, 1, CanvasColor);
  Large := nil;
  try
    SetFont(Drawn.Canvas.Font, 15, False, MutedColor);
    W := Whole + Px(10 - Halo) + Drawn.Canvas.TextWidth(Text) + Px(4);
    Large := Sized(W * Finer, Whole * Finer, CanvasColor);
    X := 0;
    if IsRightToLeft then
      X := (W - Whole) * Finer;
    if RingOn = Shortcut then begin
      Side := Whole * Finer;
      RoundBox(Large, AccentColor, X, 0, Side, Side, Side * 5 div 9);
      RoundBox(Large, CanvasColor, X + Px(2) * Finer, Px(2) * Finer, Side - Px(4) * Finer, Side - Px(4) * Finer,
        Side * 5 div 9 - Px(4) * Finer);
    end;
    Side := Px(18) * Finer;
    Y := (Whole * Finer - Side) div 2;
    X := X + Y;
    if Shortcut.Checked then begin
      RoundBox(Large, AccentColor, X, Y, Side, Side, Side * 5 div 9);
      Large.Canvas.Pen.Color := OnAccentColor;
      Large.Canvas.Pen.Width := Side div 10;
      Large.Canvas.MoveTo(X + Side * 28 div 100, Y + Side * 52 div 100);
      Large.Canvas.LineTo(X + Side * 44 div 100, Y + Side * 68 div 100);
      Large.Canvas.LineTo(X + Side * 73 div 100, Y + Side * 34 div 100);
    end else begin
      RoundBox(Large, FaintColor, X, Y, Side, Side, Side * 5 div 9);
      X := X + Side div 12;
      Y := Y + Side div 12;
      Side := Side - Side div 6;
      RoundBox(Large, CanvasColor, X, Y, Side, Side, Side * 4 div 9);
    end;

    Drawn.Width := W;
    Drawn.Height := Whole;
    Shrink(Large, Drawn);
    Drawn.Canvas.Brush.Style := bsClear;
    Y := (Whole - Drawn.Canvas.TextHeight(Text)) div 2;
    if IsRightToLeft then
      Drawn.Canvas.TextOut(Px(4), Y, #$202B + Text + #$202C)
    else
      Drawn.Canvas.TextOut(Whole + Px(10 - Halo), Y, Text);
    Tick.Bitmap := Drawn;
    Tick.SetBounds(0, 0, W, Whole);
    Place(TickArea, Px(Margin - Halo), Page.Height - Px(28) - Whole div 2, W, Whole);
  finally
    Drawn.Free;
    if Large <> nil then
      Large.Free;
  end;
end;

procedure ShortcutChanged(Sender: TObject);
begin
  DrawTick;
end;

procedure PressTick(Sender: TObject);
begin
  Shortcut.Checked := not Shortcut.Checked;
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

{ Give short text the full width. For longer text, LinePercent allows two
  balanced lines with extra room for an unbroken publisher name. }
function WidthFor(const Text: String; const Size, LinePercent: Integer): Integer;
var
  Whole: Integer;
begin
  Result := Page.Width - Px(100);
  Whole := TextWidth(Text, Size);
  if (Whole > Result) and ((Whole * LinePercent) div 100 < Result) then
    Result := (Whole * LinePercent) div 100;
end;

{ In the text's own direction. The window keeps the one Setup started with, and
  Windows takes each line by itself: so each line says it. }
procedure Say(const Control: TNewStaticText; const Text: String; const Width: Integer);
var
  Measure: TBitmap;
  Mark, Rest, Words, Line, Lines: String;
  Space: Integer;
begin
  if IsRightToLeft = WizardForm.RightToLeft then begin
    Control.Caption := Text;
    exit;
  end;
  Mark := #$202A;
  if IsRightToLeft then
    Mark := #$202B;
  Lines := '';
  Line := '';
  Rest := Text + ' ';
  Measure := Sized(1, 1, CanvasColor);
  try
    CopyFont(Control.Font, Measure.Canvas.Font);
    while Rest <> '' do begin
      Space := Pos(' ', Rest);
      Words := Copy(Rest, 1, Space - 1);
      Delete(Rest, 1, Space);
      if (Line <> '') and (Measure.Canvas.TextWidth(Line + ' ' + Words) > Width) then begin
        Lines := Lines + Mark + Line + #$202C#13#10;
        Line := Words;
      end else if Line = '' then
        Line := Words
      else
        Line := Line + ' ' + Words;
    end;
  finally
    Measure.Free;
  end;
  Control.Caption := Lines + Mark + Line + #$202C;
end;

{ Centers the button around X, or ends it at X when it is the one for the language. }
procedure DrawButton(const Button: TBitmapButton; const Text: String; const X, Y: Integer);
var
  Large, Drawn: TBitmap;
  W, H, Edge, Corner, Middle: Integer;
  Ink: TColor;
begin
  Drawn := Sized(1, 1, CanvasColor);
  Large := nil;
  try
    if Button = MainButton then begin
      SetFont(Drawn.Canvas.Font, 19, True, Shade(OnAccentColor, clHighlightText));
      W := Drawn.Canvas.TextWidth(Text) + Px(72);
      if W < Px(ButtonWidth) then
        W := Px(ButtonWidth);
      H := Px(ActionHeight);
    end else begin
      Ink := MutedColor;
      if Button = HotButton then
        Ink := TextColor;
      SetFont(Drawn.Canvas.Font, 15, False, Shade(Ink, clWindowText));
      W := Drawn.Canvas.TextWidth(Text) + Px(24);
      if Button = LanguageButton then
        W := W + Px(16);
      H := Px(32);
    end;

    { The ring needs room around the button. }
    W := W + 2 * Px(Halo);
    H := H + 2 * Px(Halo);
    Large := Sized(W * Finer, H * Finer, Shade(CanvasColor, clWindow));
    if Button = RingOn then begin
      Edge := Px(2) * Finer;
      Corner := Px(34) * Finer;
      if Button <> MainButton then
        Corner := Px(18) * Finer;
      RoundBox(Large, Shade(AccentColor, clHighlight), 0, 0, Large.Width, Large.Height, Corner);
      RoundBox(Large, Shade(CanvasColor, clWindow), Edge, Edge, Large.Width - 2 * Edge, Large.Height - 2 * Edge,
        Corner - 2 * Edge);
    end;
    if Button = MainButton then begin
      Ink := AccentColor;
      if Button = HotButton then
        Ink := AccentHotColor;
      Edge := Px(Halo) * Finer;
      RoundBox(Large, Shade(Ink, clHighlight), Edge, Edge, Large.Width - 2 * Edge, Large.Height - 2 * Edge,
        Px(24) * Finer);
    end else if Button = LanguageButton then begin
      { An arrow down says that there is a list. }
      Edge := Px(17 + Halo) * Finer;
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
      Edge := Px(28 + Halo)
    else
      Edge := Px(12 + Halo);
    if IsRightToLeft then
      { From the right, also around a name in Latin letters. }
      Drawn.Canvas.TextOut(Edge, Middle, #$202B + Text + #$202C)
    else
      Drawn.Canvas.TextOut(Edge, Middle, Text);

    Button.Caption := Text;
    Button.Bitmap := Drawn;
    { It keeps two pixels around the picture to show that it has the focus. }
    if Button = LanguageButton then
      Place(Button, X - W + Px(Halo) - 2, Y - Px(Halo) - 2, W + 4, H + 4)
    else
      Place(Button, X - W div 2 - 2, Y - Px(Halo) - 2, W + 4, H + 4);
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

{ These wait for the person. The advice says what to choose for as long as it takes. }
function WindowsMayAsk: Boolean;
begin
  Result := (Step = 'StepDriver') or (Step = 'StepNewDriver');
end;

function StepText: String;
begin
  if not WindowsMayAsk and (GetTickCount - StepSince >= SlowAfter) then
    Result := T('StepSlow')
  else
    Result := T(Step);
end;

{ Below the bar. }
procedure ShowStep(const Text: String);
begin
  Now.Visible := Bar.Visible and (Turned >= WordsFrom);
  SetFont(Now.Font, 16, False, Shade(MutedColor, clWindowText));
  Say(Now, Text, Page.Width - Px(100));
  Now.SetBounds(Px(50), Bar.Top + Px(BarTop + BarHeight + 13), Page.Width - Px(100), Px(24));
  Now.AdjustHeight;
end;

{ Windows draws dots around what has the focus. Ours is a ring. }
procedure WithoutDots(const Control: TWinControl);
begin
  { WM_QUERYUISTATE, and WM_UPDATEUISTATE with UIS_SET and UISF_HIDEFOCUS. }
  if SendMessage(Control.Handle, $129, 0, 0) and 1 = 0 then
    SendMessage(Control.Handle, $128, $10001, 0);
end;

{ DWMWA_CLOAK: the window is there and draws itself, but nobody sees it. }
procedure Cloak(const Yes: Boolean);
var
  Value: Longword;
begin
  Value := 0;
  if Yes then
    Value := 1;
  DwmSetWindowAttribute(WizardForm.Handle, 13, Value, 4);
end;

procedure ShowPage;
var
  Title, Text, MainText, QuietText: String;
  Middle, Y: Integer;
  Home: TShows;
begin
  Title := '';
  Text := '';
  MainText := '';
  QuietText := '';
  Home := Shows;
  if (Shows = shWorking) or (Shows = shOpening) then
    Home := shWorking;
  case Home of
    shHome: begin
      if Does = doInstall then
        Title := AppTitle
      else
        Title := T(Doing + 'Title');
      Text := FmtMessage(T(Doing + 'Line'), ['{#AppVersion}']);
      MainText := FmtMessage(T(Doing + 'Button'), ['{#AppVersion}']);
      if Does = doGoBack then begin
        { The newer one is the better one. }
        QuietText := MainText;
        MainText := T('KeepButton');
      end;
    end;
    shWorking: begin
      Title := FmtMessage(T(Doing + 'Work'), ['{#AppVersion}']);
      if Does = doInstall then
        Text := T('FreshLine')
      else
        Text := T('UpdateLine');
    end;
    shNoSpace: begin
      Title := T('SpaceTitle');
      Text := FmtMessage(T('SpaceLine'), [IntToStr(SpaceNeeded), ExtractFileDrive(WizardDirValue)]);
      MainText := T('TryAgainButton');
    end;
    shReady: begin
      Title := T('DoneTitle');
      Text := T('ReadyLine');
      MainText := T('OpenButton');
    end;
    shProblem: begin
      Title := T('ProblemTitle');
      Text := T(Problem);
      if Problem = 'ProblemNotAllowed' then
        MainText := T('TryAgainButton')
      else
        MainText := T('CloseButton');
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

  { The name is large, a sentence is smaller. }
  if (Does = doInstall) and ((Home = shHome) or (Home = shWorking)) then
    SetFont(Heading.Font, 36, True, Shade(TextColor, clWindowText))
  else
    SetFont(Heading.Font, 28, True, Shade(TextColor, clWindowText));
  if Title = AppTitle then begin
    Heading.Font.Name := 'Geist SemiBold';
    Heading.Font.Style := [];
  end;
  Say(Heading, Title, Page.Width - Px(64));
  Heading.SetBounds(Px(30), Px(TitleTop), Page.Width - Px(60), Px(40));
  Heading.AdjustHeight;

  SetFont(Line.Font, 18, False, Shade(MutedColor, clWindowText));
  Y := WidthFor(Text, 18, 60);
  Say(Line, Text, Y - 4);
  Line.SetBounds(Middle - Y div 2, Heading.Top + Heading.Height + Px(6), Y, Px(24));
  Line.AdjustHeight;

  { The bar stays where the button was. }
  if (Home <> shWorking) or (ActionY = 0) then begin
    ActionY := Px(ActionTop);
    if Line.Top + Line.Height + Px(20) > ActionY then
      ActionY := Line.Top + Line.Height + Px(20);
  end;
  Y := ActionY;

  Bar.Visible := (Shows = shWorking) or (Shows = shOpening);
  Now.Visible := False;
  if Bar.Visible then begin
    MainText := '';
    Bar.SetBounds(Middle - Bar.Width div 2, Y, Bar.Width, Bar.Height);
    if Shows = shWorking then
      ShowStep(StepText)
    else
      ShowStep(T('DoneLine'));
    { In the button's place before the button goes. }
    DrawBar;
  end;

  MainButton.Visible := MainText <> '';
  if MainButton.Visible then begin
    DrawButton(MainButton, MainText, Middle, Y);
    Y := Y + Px(ActionHeight) + Px(16);
  end;
  QuietButton.Visible := QuietText <> '';
  if QuietButton.Visible then
    DrawButton(QuietButton, QuietText, Middle, Y);

  LanguageButton.Visible := (Shows = shHome) or (Shows = shNoSpace);
  if LanguageButton.Visible then
    DrawButton(LanguageButton, LanguageName(Language), Page.Width - Px(Margin - 12), Page.Height - Px(44));

  Shortcut.Visible := (Shows = shHome) and (Does = doInstall);
  TickArea.Visible := Shortcut.Visible and not HighContrast;
  if Shortcut.Visible then begin
    SetFont(Shortcut.Font, 15, False, Shade(MutedColor, clWindowText));
    Shortcut.Caption := T('Shortcut');
    Place(Shortcut, Px(Margin), Page.Height - Px(41), Px(30) + TextWidth(Shortcut.Caption, 15), Px(26));
    DrawTick;
    { Ours covers all of it. }
    if not HighContrast then
      Shortcut.SetBounds(TickArea.Left + 1, Shortcut.Top, TickArea.Width - 2, Shortcut.Height);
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
  step that ends early lets the bar catch up. One that takes longer leaves it
  standing there, and the words below it say what Setup waits for. It never goes
  back. }
procedure Begins(const Name: String; const Goal: Extended; const Takes: Integer);
begin
  if Goal > ProgressGoal then begin
    ProgressGoal := Goal;
    ProgressTakes := Takes;
  end;
  if Name = Step then
    exit;
  Step := Name;
  StepSince := GetTickCount;
  SaidSlow := False;
  ShowStep(StepText);
  { Some steps wait for something without letting anything be drawn. }
  Now.Update;
  Announce(Now);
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
    { TPM_RETURNCMD and TPM_BOTTOMALIGN, and TPM_RIGHTALIGN where the button is on the right. }
    Flags := $120;
    Spot.X := 0;
    Spot.Y := 0;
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
    { So that Enter installs, and doesn't open the list again. }
    WizardForm.ActiveControl := MainButton;
  end;
end;

function HasSpace: Boolean;
var
  Free, Total: Int64;
begin
  Result := not GetSpaceOnDisk64(ExtractFileDrive(WizardDirValue), Free, Total) or
    (Free >= Int64(SpaceNeeded) * 1024 * 1024);
end;

{ The app's window: a folder with the app's name can be open, too. Next to the
  clock, the app keeps a window that isn't visible. }
function AppIsThere(const Visible: Boolean): Boolean;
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
    Result := (IsWindowVisible(Window) or not Visible) and (Copy(Name, 1, Length) <> 'CabinetWClass');
    if not Result then
      Window := FindWindowEx(0, Window, 0, AppTitle);
  end;
end;

{ The button turns into the bar, and then the installation begins (NextFrame). }
procedure Start;
begin
  if not HasSpace then begin
    Turn(shNoSpace);
    exit;
  end;
  Starting := True;
  Step := 'StepFiles';
  { Setup closes it first (BeginFiles). }
  if AppIsThere(False) then
    Step := 'StepClosing';
  StepSince := GetTickCount;
  ProgressTakes := 1000;
  Turn(shWorking);
end;

procedure PressMain(Sender: TObject);
begin
  if (Shows = shBlocked) or ((Shows = shHome) and (Does = doGoBack)) then
    WizardForm.CancelButton.OnClick(WizardForm.CancelButton)
  else if (Shows = shHome) or (Shows = shNoSpace) then
    Start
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
    shHome: Start;
    shProblem: begin
      OpenApp;
      Leave := True;
      PressNext := True;
    end;
    shRestart: begin
      WizardForm.NoRadio.Checked := True;
      Leave := True;
      PressNext := True;
    end;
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

{ ---- Windows' question ----------------------------------------------------

  Windows asks about the driver's publisher in a window of its own. It comes from
  the background, so it can open behind others. }

function SaidBy(const Window: Longword): String;
begin
  Result := StringOfChar(' ', 255);
  Result := Copy(Result, 1, GetWindowText(Window, Result, 255));
end;

procedure WindowsAsksNow;
var
  Window: Longword;
begin
  SetArrayLength(WereThere, 0);
  Window := GetTopWindow(0);
  while Window <> 0 do begin
    if IsWindowVisible(Window) then begin
      SetArrayLength(WereThere, GetArrayLength(WereThere) + 1);
      WereThere[GetArrayLength(WereThere) - 1] := Window;
    end;
    { GW_HWNDNEXT: the one below it. }
    Window := NextWindow(Window, 2);
  end;
  UpdateWindowSaid := SaidBy(FindWindowByClassName(UpdateWindowClass));
  Tell(UpdateStep, StepMayAsk);
  AsksSince := GetTickCount;
  LookedAt := AsksSince;
  SaysSo := False;
  Asks := True;
end;

{ An update window that doesn't know that Windows may ask still says "about half
  a minute". This one takes its place, without the keyboard. }
procedure TakeItsPlace;
var
  Window: Longword;
  Style: Longint;
begin
  Window := FindWindowByClassName(UpdateWindowClass);
  SaysSo := (Window <> 0) and (SaidBy(Window) <> UpdateWindowSaid);
  if SaysSo then
    exit;
  InPlaceOf := Window;
  StaysHidden := False;
  { GWL_EXSTYLE, WS_EX_NOACTIVATE }
  Style := GetWindowLong(WizardForm.Handle, -20);
  SetWindowLong(WizardForm.Handle, -20, Style or $08000000);
  WizardForm.Visible := True;
  SetWindowLong(WizardForm.Handle, -20, Style);
  { Above what is there: HWND_TOPMOST and HWND_NOTOPMOST with SWP_NOSIZE,
    SWP_NOMOVE and SWP_NOACTIVATE. }
  SetWindowPos(WizardForm.Handle, $FFFFFFFF, 0, 0, 0, 0, $13);
  SetWindowPos(WizardForm.Handle, $FFFFFFFE, 0, 0, 0, 0, $13);
  { SW_HIDE }
  if InPlaceOf <> 0 then
    ShowWindow(InPlaceOf, 0);
end;

{ What other programs open below this window from then on, such as the question,
  comes in front of it, and gets the keyboard if this one has it. }
procedure MakeRoom;
var
  Window, Opened, Own, Process: Longword;
  I: Integer;
begin
  Opened := 0;
  GetWindowThreadProcessId(WizardForm.Handle, Own);
  Window := NextWindow(WizardForm.Handle, 2);
  while Window <> 0 do begin
    if IsWindowVisible(Window) and (Window <> InPlaceOf) then begin
      I := GetArrayLength(WereThere) - 1;
      while (I >= 0) and (WereThere[I] <> Window) do
        I := I - 1;
      GetWindowThreadProcessId(Window, Process);
      if (I < 0) and (Process <> Own) then
        Opened := Window;
    end;
    Window := NextWindow(Window, 2);
  end;
  if Opened = 0 then
    exit;
  if GetForegroundWindow = WizardForm.Handle then
    SetForegroundWindow(Opened);
  { SWP_NOSIZE, SWP_NOMOVE and SWP_NOACTIVATE }
  SetWindowPos(WizardForm.Handle, Opened, 0, 0, 0, 0, $13);
end;

procedure WindowsAskedAll;
begin
  if not Asks then
    exit;
  Asks := False;
  Tell(UpdateStep, StepFilesInPlace);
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

{ Windows' question covers the middle of the page. What to choose there is below
  it, for as long as Windows may ask. }
procedure ShowAdvice(Passed: Longword);
var
  Before: Extended;
  Text: String;
  W: Integer;
begin
  Before := Advised;
  { A slow PC takes longer, and doesn't jump. }
  if Passed > 40 then
    Passed := 40;
  if Asks then
    Advised := Part(Advised + Passed * 1.0 / AdviceTakes)
  else
    Advised := Part(Advised - Passed * 1.0 / AdviceTakes);
  if StandsStill or HighContrast then begin
    Advised := 0;
    if Asks then
      Advised := 1;
  end;
  if Advised = Before then
    exit;
  if Before = 0 then begin
    Text := T('DriverAdvice');
    { Keep the name together so it can be compared with Windows' question. }
    StringChangeEx(Text, 'SignPath Foundation', 'SignPath' + #$00A0 + 'Foundation', True);
    SetFont(Advice.Font, 20, False, Shade(CanvasColor, clWindowText));
    W := WidthFor(Text, 20, 70);
    Say(Advice, Text, W - 4);
    Advice.SetBounds((Page.Width - W) div 2, 0, W, Px(28));
    Advice.AdjustHeight;
    Advice.Top := Page.Height - Px(AdviceBottom) - Advice.Height;
  end;
  if not HighContrast then
    Advice.Font.Color := Mixed(CanvasColor, TextColor, Advised);
  Advice.Visible := Advised > 0;
  if Before = 0 then
    Announce(Advice);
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
    DrawButton(Button, Button.Caption, Page.Width - Px(Margin - 12), Button.Top + 2 + Px(Halo))
  else
    DrawButton(Button, Button.Caption, Page.Width div 2, Button.Top + 2 + Px(Halo));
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

procedure ShowFocus;
var
  Focused, Before: TWinControl;
begin
  { The window knows whether somebody uses the keyboard (UISF_HIDEFOCUS). }
  ByKeyboard := SendMessage(WizardForm.Handle, $129, 0, 0) and 1 = 0;
  WithoutDots(MainButton);
  WithoutDots(QuietButton);
  WithoutDots(LanguageButton);
  if not HighContrast then
    WithoutDots(Shortcut);

  Focused := nil;
  if ByKeyboard and WizardForm.Active then begin
    if MainButton.Focused then
      Focused := MainButton
    else if QuietButton.Focused then
      Focused := QuietButton
    else if LanguageButton.Focused then
      Focused := LanguageButton
    else if Shortcut.Focused then
      Focused := Shortcut;
  end;
  if Focused = RingOn then
    exit;
  Before := RingOn;
  RingOn := Focused;
  if (Before = Shortcut) or (RingOn = Shortcut) then
    DrawTick;
  if (Before = MainButton) or (RingOn = MainButton) then
    Redraw(MainButton);
  if (Before = QuietButton) or (RingOn = QuietButton) then
    Redraw(QuietButton);
  if (Before = LanguageButton) or (RingOn = LanguageButton) then
    Redraw(LanguageButton);
end;

{ Inno Setup disables its window while it waits for a program, and Windows
  doesn't move a disabled one. After the files it can't be cancelled any more,
  so there is nothing on it to press by mistake. A box in front of it, a
  question or an error, keeps it disabled. }
procedure LetItMove;
begin
  if (Shows = shWorking) and WizardForm.Visible and not WizardForm.CancelButton.Enabled and
      not IsWindowEnabled(WizardForm.Handle) and (GetLastActivePopup(WizardForm.Handle) = WizardForm.Handle) then
    EnableWindow(WizardForm.Handle, True);
end;

procedure NextFrame(Window, Message, Id, Time: Longword);
var
  Passed: Longword;
begin
  Passed := GetTickCount - LastFrame;
  LastFrame := GetTickCount;

  if Bar.Visible and (Turned < 1) then begin
    { A slow PC takes longer, and doesn't jump. }
    if Passed > 40 then
      Passed := 40;
    Turned := Turned + Passed * 1.0 / TurnTakes;
    if (Turned > 1) or StandsStill then
      Turned := 1;
    Now.Visible := Turned >= WordsFrom;
  end;

  if Shows = shWorking then begin
    { [Run] names its steps in StatusMsg. }
    case WizardForm.StatusLabel.Caption of
      'check': Begins('StepDisplay', 0.75, 3000);
      { These two wait for an answer. }
      'driver': Begins('StepDriver', 0.8, 5000);
      'update': Begins('StepNewDriver', 0.95, 5000);
      'display': Begins('StepDisplay', 0.93, 5000);
    end;
    if not WindowsMayAsk and not SaidSlow and (GetTickCount - StepSince >= SlowAfter) then begin
      SaidSlow := True;
      ShowStep(StepText);
      Announce(Now);
    end;
    Progress := Closer(Progress, ProgressGoal, ProgressTakes, Passed);
  end else if Shows = shOpening then
    Progress := Closer(Progress, 1, 300, Passed);
  DrawBar;
  ShowAdvice(Passed);

  if Starting and (Turned >= 1) then begin
    Starting := False;
    PressNext := True;
  end;

  LetItMove;
  if Asks and (GetTickCount - LookedAt >= LookEvery) then begin
    LookedAt := GetTickCount;
    if StaysHidden and not SaysSo and (GetTickCount - AsksSince >= SaysSoWithin) then
      TakeItsPlace;
    { Do not take focus from someone dragging the window. }
    if not StaysHidden and (GetCapture = 0) then
      MakeRoom;
  end;

  Hover;
  { The wizard gives the focus to its own button behind the page. }
  if WizardForm.NextButton.Focused then
    if MainButton.CanFocus then
      WizardForm.ActiveControl := MainButton
    else if QuietButton.CanFocus then
      WizardForm.ActiveControl := QuietButton;

  ShowFocus;

  { This message comes when everything else is drawn. }
  if Hidden and not StaysHidden and WizardForm.Visible then begin
    Hidden := False;
    Cloak(False);
  end;

  if StartApp then begin
    StartApp := False;
    OpenApp;
    OpenedAt := GetTickCount;
  end else if ((Shows = shOpening) or (Shows = shReady)) and (OpenedAt <> 0) then begin
    if (SeenAt = 0) and AppIsThere(True) then
      SeenAt := GetTickCount;
    if (SeenAt <> 0) and (GetTickCount - OpenedAt >= DoneFor) then
      PressNext := True
    else if (Shows = shOpening) and (GetTickCount - OpenedAt >= AppOpensWithin) then
      Turn(shReady);
  end;

  { While somebody drags the window, this runs inside Windows' own loop for that.
    An installation that began there would hold it up, and the window couldn't be
    moved again until the end. }
  if PressNext and (GetCapture = 0) then begin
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
  Moves: Longword;
begin
  HighContrast := HighContrastActive;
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
  { Its own color, and what is behind it. }
  Result.StyleElements := [seClient];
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

  { GWL_EXSTYLE, WS_EX_COMPOSITED: everything on the page changes at once. }
  SetWindowLong(Page.Handle, -20, GetWindowLong(Page.Handle, -20) or $02000000);

  { The wizard's own page and buttons are behind it: the buttons still answer
    to Enter and Escape. }
  WizardForm.OuterNotebook.Visible := False;
  WizardForm.Bevel.Visible := False;
  WizardForm.NextButton.TabStop := False;
  WizardForm.CancelButton.TabStop := False;
  WizardForm.BackButton.TabStop := False;
  Page.BringToFront;

  Light := TBitmapImage.Create(WizardForm);
  Bare(Light);
  Light.Parent := Page;
  if HighContrast then begin
    Light.SetBounds((Page.Width - Px(LogoSize)) div 2, Px(LogoTop), Px(LogoSize), Px(LogoSize));
    ShowPicture(Light, 'icon_256.png');
  end else begin
    Light.SetBounds(0, 0, Page.Width, Px(PictureHeight));
    ShowPicture(Light, 'logo.png');
  end;

  Heading := AddText;
  Line := AddText;
  Bar := TBitmapImage.Create(WizardForm);
  Bare(Bar);
  Bar.Parent := Page;
  Bar.SetBounds(0, 0, Px(ActionWidth), Px(ActionHeight));
  Bar.Bitmap := Sized(Bar.Width, Bar.Height, Shade(CanvasColor, clWindow));
  Bar.Visible := False;
  DrawnBar := -1;
  Now := AddText;
  Advice := AddText;
  Advice.Visible := False;

  MainButton := AddButton(@PressMain);
  Shortcut := TNewCheckBox.Create(WizardForm);
  Shortcut.Parent := Page;
  { The font's color is the page's, the rest is the style's. }
  Shortcut.StyleElements := [seClient];
  { On, unless the command line says otherwise. }
  Shortcut.Checked := (Pos('desktopicon', ExpandConstant('{param:TASKS|desktopicon}')) > 0) and
    (Pos('!desktopicon', ExpandConstant('{param:TASKS|}') + ExpandConstant('{param:MERGETASKS|}')) = 0);
  Shortcut.OnClick := @ShortcutChanged;
  TickArea := TPanel.Create(WizardForm);
  Bare(TickArea);
  TickArea.BevelOuter := bvNone;
  TickArea.ParentBackground := False;
  TickArea.Color := CanvasColor;
  TickArea.OnClick := @PressTick;
  TickArea.Parent := Page;
  Tick := TBitmapImage.Create(WizardForm);
  Bare(Tick);
  Tick.Parent := TickArea;
  Tick.OnClick := @PressTick;
  QuietButton := AddButton(@PressQuiet);
  LanguageButton := AddButton(@PickLanguage);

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
  if WizardSilent then begin
    Shows := shWorking;
    Turned := 1;
    Step := 'StepFiles';
    StepSince := GetTickCount;
    ProgressTakes := 1000;
  end;
  ShowPage;
  { The app's own update window is there instead: this one never appears. }
  StaysHidden := WizardSilent and (FindWindowByClassName(UpdateWindowClass) <> 0);
  Hidden := True;
  Cloak(True);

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

function NextButtonClick(CurPageID: Integer): Boolean;
var
  Error: Integer;
begin
  Result := True;
  if WizardSilent then
    exit;
  if (CurPageID = wpWelcome) and (Shows <> shWorking) then begin
    { Enter. It presses what has the focus. }
    Result := False;
    if LanguageButton.Focused then
      PickLanguage(nil)
    else if QuietButton.Focused then
      PressQuiet(nil)
    else
      PressMain(nil);
  end else if CurPageID = wpWelcome then
    Result := not Starting
  else if (CurPageID = wpFinished) and QuietButton.Focused and not Leave then begin
    PressQuiet(nil);
    Result := False;
  end else if (CurPageID = wpFinished) and not Leave then begin
    case Shows of
      shReady:
        if SeenAt = 0 then
          OpenApp;
      shRestart: WizardForm.YesRadio.Checked := True;
      shProblem:
        if Problem = 'ProblemNotAllowed' then
          { Windows asks again and the app opens as the person at the screen. }
          ShellExecAsOriginalUser('', ExpandConstant('{srcexe}'), '', '', SW_SHOWNORMAL, ewNoWait, Error);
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
  Begins('StepFirewall', 0.7, 6000);
end;

procedure DeinitializeSetup;
begin
  { It says how the update ended. SW_SHOWNOACTIVATE. }
  if InPlaceOf <> 0 then
    ShowWindow(InPlaceOf, 4);
  if Timer <> 0 then
    KillTimer(0, Timer);
end;
