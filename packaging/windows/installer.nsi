; NoteF Windows Installer (NSIS)
; Compiled in CI with: makensis /DVERSION=x.y.z /DBINARY_PATH=..\target\release\NoteF.exe packaging\windows\installer.nsi

!include "MUI2.nsh"

!ifndef VERSION
  !define VERSION "0.1.0"
!endif

!ifndef BINARY_PATH
  !define BINARY_PATH "..\..\target\release\NoteF.exe"
!endif

!ifndef ICON_PATH
  !define ICON_PATH "..\..\crates\notef-app\assets\notef.ico"
!endif

!ifndef OUT_FILE
  !define OUT_FILE "NoteF-${VERSION}-x86_64-setup.exe"
!endif

Name "NoteF ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$PROGRAMFILES64\NoteF"
InstallDirRegKey HKLM "Software\NoteF" "InstallDir"
RequestExecutionLevel admin
Unicode True
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
!define MUI_ICON "${ICON_PATH}"
!define MUI_UNICON "${ICON_PATH}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\NoteF.exe"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "NoteF Desktop Application" SecMain
  SectionIn RO
  SetShellVarContext all
  SetOutPath "$INSTDIR"

  File /oname=NoteF.exe "${BINARY_PATH}"
  File /oname=notef.ico "${ICON_PATH}"

  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Start Menu & Desktop shortcuts
  CreateDirectory "$SMPROGRAMS\NoteF"
  CreateShortcut "$SMPROGRAMS\NoteF\NoteF.lnk" "$INSTDIR\NoteF.exe" "" "$INSTDIR\notef.ico" 0
  CreateShortcut "$SMPROGRAMS\NoteF\Uninstall NoteF.lnk" "$INSTDIR\Uninstall.exe"
  CreateShortcut "$DESKTOP\NoteF.lnk" "$INSTDIR\NoteF.exe" "" "$INSTDIR\notef.ico" 0

  ; App installation & Add/Remove Programs metadata
  WriteRegStr HKLM "Software\NoteF" "InstallDir" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NoteF" "DisplayName" "NoteF"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NoteF" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NoteF" "Publisher" "utiloom.in"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NoteF" "URLInfoAbout" "https://utiloom.in"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NoteF" "DisplayIcon" "$INSTDIR\notef.ico"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NoteF" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NoteF" "NoModify" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NoteF" "NoRepair" 1

  ; Register "Open with NoteF" for .md and .markdown files without hijacking existing defaults
  WriteRegStr HKLM "Software\Classes\Applications\NoteF.exe" "FriendlyAppName" "NoteF"
  WriteRegStr HKLM "Software\Classes\Applications\NoteF.exe\DefaultIcon" "" "$INSTDIR\notef.ico"
  WriteRegStr HKLM "Software\Classes\Applications\NoteF.exe\shell\open\command" "" '"$INSTDIR\NoteF.exe" "%1"'
  WriteRegStr HKLM "Software\Classes\NoteF.MarkdownFile" "" "Markdown Document"
  WriteRegStr HKLM "Software\Classes\NoteF.MarkdownFile\DefaultIcon" "" "$INSTDIR\notef.ico"
  WriteRegStr HKLM "Software\Classes\NoteF.MarkdownFile\shell\open\command" "" '"$INSTDIR\NoteF.exe" "%1"'
  WriteRegStr HKLM "Software\Classes\.md\OpenWithProgids" "NoteF.MarkdownFile" ""
  WriteRegStr HKLM "Software\Classes\.markdown\OpenWithProgids" "NoteF.MarkdownFile" ""
SectionEnd

Section "Uninstall"
  SetShellVarContext all

  Delete "$INSTDIR\NoteF.exe"
  Delete "$INSTDIR\notef.ico"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\NoteF\NoteF.lnk"
  Delete "$SMPROGRAMS\NoteF\Uninstall NoteF.lnk"
  RMDir "$SMPROGRAMS\NoteF"
  Delete "$DESKTOP\NoteF.lnk"

  DeleteRegKey HKLM "Software\NoteF"
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NoteF"
  DeleteRegKey HKLM "Software\Classes\Applications\NoteF.exe"
  DeleteRegKey HKLM "Software\Classes\NoteF.MarkdownFile"
  DeleteRegValue HKLM "Software\Classes\.md\OpenWithProgids" "NoteF.MarkdownFile"
  DeleteRegValue HKLM "Software\Classes\.markdown\OpenWithProgids" "NoteF.MarkdownFile"
SectionEnd
