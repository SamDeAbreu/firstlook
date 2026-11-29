; FirstLook installer for Windows (Inno Setup 6).
;
; Per-user install by default (no administrator rights; useful on managed
; laptops): %LOCALAPPDATA%\Programs\FirstLook. Registers firstlook:// view
; links, .firstlook view files and .firstlook-figure figures, and optionally "Open with FirstLook"
; for NetCDF/HDF5 files (without taking over their default program).
;
; Build (CI does this):
;   iscc /DAppVersion=0.1.0 /DSourceDir=dist\firstlook packaging\windows\firstlook.iss

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\dist\firstlook"
#endif

[Setup]
AppId={{6F4C2D1E-8A5B-4E7F-9C3D-2B1A0F9E8D7C}
AppName=FirstLook
AppVersion={#AppVersion}
AppVerName=FirstLook {#AppVersion}
AppPublisher=FirstLook contributors
AppPublisherURL=https://github.com/SamDeAbreu/nc-dataview
DefaultDirName={autopf}\FirstLook
DefaultGroupName=FirstLook
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=FirstLook-Setup-{#AppVersion}-x86_64
SetupIconFile=firstlook.ico
UninstallDisplayIcon={app}\firstlook.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked
Name: "openwith"; Description: "Offer FirstLook in ""Open with"" for NetCDF and HDF5 files (.nc, .nc4, .cdf, .h5, .hdf5, .he5)"

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\FirstLook"; Filename: "{app}\firstlook.exe"
Name: "{autodesktop}\FirstLook"; Filename: "{app}\firstlook.exe"; Tasks: desktopicon

[Registry]
; firstlook://view/... links open in FirstLook.
Root: HKA; Subkey: "Software\Classes\firstlook"; ValueType: string; ValueName: ""; ValueData: "URL:FirstLook view link"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\firstlook"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\firstlook\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\firstlook.exe"",0"
Root: HKA; Subkey: "Software\Classes\firstlook\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\firstlook.exe"" ""%1"""
; .firstlook view files.
Root: HKA; Subkey: "Software\Classes\.firstlook"; ValueType: string; ValueName: ""; ValueData: "FirstLook.View"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\FirstLook.View"; ValueType: string; ValueName: ""; ValueData: "FirstLook view"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\FirstLook.View\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\firstlook.exe"",0"
Root: HKA; Subkey: "Software\Classes\FirstLook.View\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\firstlook.exe"" ""%1"""
; .firstlook-figure files (Figure mode).
Root: HKA; Subkey: "Software\Classes\.firstlook-figure"; ValueType: string; ValueName: ""; ValueData: "FirstLook.Figure"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\FirstLook.Figure"; ValueType: string; ValueName: ""; ValueData: "FirstLook figure"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\FirstLook.Figure\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\firstlook.exe"",0"
Root: HKA; Subkey: "Software\Classes\FirstLook.Figure\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\firstlook.exe"" ""%1"""
; "Open with" for data files (their default program is left alone).
Root: HKA; Subkey: "Software\Classes\FirstLook.Data"; ValueType: string; ValueName: ""; ValueData: "NetCDF / HDF5 data"; Flags: uninsdeletekey; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\FirstLook.Data\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\firstlook.exe"",0"; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\FirstLook.Data\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\firstlook.exe"" ""%1"""; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\.nc\OpenWithProgids"; ValueType: string; ValueName: "FirstLook.Data"; ValueData: ""; Flags: uninsdeletevalue; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\.nc4\OpenWithProgids"; ValueType: string; ValueName: "FirstLook.Data"; ValueData: ""; Flags: uninsdeletevalue; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\.cdf\OpenWithProgids"; ValueType: string; ValueName: "FirstLook.Data"; ValueData: ""; Flags: uninsdeletevalue; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\.h5\OpenWithProgids"; ValueType: string; ValueName: "FirstLook.Data"; ValueData: ""; Flags: uninsdeletevalue; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\.hdf5\OpenWithProgids"; ValueType: string; ValueName: "FirstLook.Data"; ValueData: ""; Flags: uninsdeletevalue; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\.he5\OpenWithProgids"; ValueType: string; ValueName: "FirstLook.Data"; ValueData: ""; Flags: uninsdeletevalue; Tasks: openwith

[Run]
Filename: "{app}\firstlook.exe"; Description: "Start FirstLook"; Flags: nowait postinstall skipifsilent
