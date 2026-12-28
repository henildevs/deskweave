; SPDX-License-Identifier: GPL-3.0-only
; The installer for Windows, for one person and without an administrator (docs/plan/19-windows.md).
; scripts/windows-installer.ps1 gives it NAME, VERSION, FROM (a folder with all files), KB and OUT.
; Only parts that belong to NSIS itself: plugins from elsewhere make virus scanners suspicious.
;
; Nothing is ever half there. All new files are first written beside the old ones, then the programs end, and only then
; the files change places. Until the last step each error leads back to what was there before.
Unicode true
ManifestDPIAware true
ManifestSupportedOS all
SetCompressor /SOLID lzma
Name "${NAME}"
Caption "${NAME}"
UninstallCaption "${NAME}"
OutFile "${OUT}"
RequestExecutionLevel user
BrandingText " "
AutoCloseWindow true
ShowInstDetails nevershow
ShowUninstDetails nevershow
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${NAME}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${NAME}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "GPL-3.0-only"

!include LogicLib.nsh
!include nsDialogs.nsh
!include WinMessages.nsh
!define ENTRY "Software\Microsoft\Windows\CurrentVersion\Uninstall\deskweave"
!define NEW "$INSTDIR\deskweave-new"
!define OLD "$INSTDIR\deskweave-old"
!define PAPER F4F4F2
!define INK 1B1F22
!define PAPER_DARK 1B1F22
!define INK_DARK F2F3EE
Var Look     ; "light", "dark", or "contrast": then only the colours that the person has chosen
Var Dark     ; 1 if the picture for dark is the right one
Var Before   ; the version that is there already
Var Command  ; the `deskweave` that ends the programs
Var Failed
Var Picture
Var Image
Var Font
Var Box
Var AlsoSettings

!macro COLOUR control ; SetCtlColors takes no variables
  ${If} $Look == "contrast"
    SetCtlColors ${control} SYSCLR:8 SYSCLR:5
  ${ElseIf} $Look == "dark"
    SetCtlColors ${control} ${INK_DARK} ${PAPER_DARK}
  ${Else}
    SetCtlColors ${control} ${INK} ${PAPER}
  ${EndIf}
!macroend

!define MUI_ICON "windows.ico"
!define MUI_UNICON "windows.ico"
!define MUI_BGCOLOR ${PAPER}
!define MUI_TEXTCOLOR ${INK}
!define MUI_INSTFILESPAGE_PROGRESSBAR "smooth"
!define MUI_CUSTOMFUNCTION_GUIINIT Colours
!define MUI_CUSTOMFUNCTION_UNGUIINIT un.Colours
!include MUI2.nsh

!insertmacro MUI_PAGE_INIT
!insertmacro MUI_PAGE_FUNCTION_FULLWINDOW ; our page goes from edge to edge, as the welcome page of NSIS does
Page custom Start
!define MUI_PAGE_HEADER_TEXT "${NAME} comes to this computer"
!define MUI_PAGE_HEADER_SUBTEXT "A few seconds."
!define MUI_INSTFILESPAGE_ABORTHEADER_TEXT "${NAME} could not be installed"
!define MUI_INSTFILESPAGE_ABORTHEADER_SUBTEXT "Nothing was changed."
!define MUI_PAGE_CUSTOMFUNCTION_SHOW Progress
!insertmacro MUI_PAGE_INSTFILES

!insertmacro MUI_UNPAGE_INIT
!insertmacro MUI_PAGE_FUNCTION_FULLWINDOW
UninstPage custom un.Start un.Chosen
!define MUI_PAGE_HEADER_TEXT "${NAME} leaves this computer"
!define MUI_PAGE_HEADER_SUBTEXT "A few seconds."
!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.Progress
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Every file. A name that a later version no longer has stays in this list: an older one is still updated and removed.
; And `deskweave-media.exe` is there already: so far only a build for trying brings it.
!macro FILES do
  !insertmacro ${do} "deskweaved.exe"
  !insertmacro ${do} "deskweave.exe"
  !insertmacro ${do} "deskweave-ui.exe"
  !insertmacro ${do} "deskweave-media.exe"
  !insertmacro ${do} "uninstall.exe"
  !insertmacro ${do} "licence.txt"
  !insertmacro ${do} "licences.txt"
  !insertmacro ${do} "font-license.txt"
!macroend

; Each of these can be repeated: what is done already, it leaves alone. ChangePlaces knows which one is right at what time.
!macro TAKE file ; Windows allows another name also for a program that runs
  ${If} $Failed == ""
  ${AndIf} ${FileExists} "$INSTDIR\${file}"
    ClearErrors
    Rename "$INSTDIR\${file}" "${OLD}\${file}"
    ${If} ${Errors}
      StrCpy $Failed 1
    ${EndIf}
  ${EndIf}
!macroend
!macro PUT file
  ${If} $Failed == ""
  ${AndIf} ${FileExists} "${NEW}\${file}"
    ClearErrors
    Rename "${NEW}\${file}" "$INSTDIR\${file}"
    ${If} ${Errors}
      StrCpy $Failed 1
    ${EndIf}
  ${EndIf}
!macroend
!macro PUT_BACK file ; $0: one could not go
  ${If} ${FileExists} "$INSTDIR\${file}"
    ClearErrors
    Rename "$INSTDIR\${file}" "${NEW}\${file}"
    ${If} ${Errors}
      StrCpy $0 1
    ${EndIf}
  ${EndIf}
!macroend
; With one in its place, it does nothing.
!macro BRING_BACK file
  Rename "${OLD}\${file}" "$INSTDIR\${file}"
!macroend

; File by file: `RMDir /r` goes through a link to another folder, and empties that one.
!macro CLEAR_NEW file
  Delete "${NEW}\${file}"
!macroend
!macro CLEAR_OLD file
  Delete "${OLD}\${file}"
!macroend

; Nobody can write into a program that runs.
!macro RUNS program
  ${If} ${FileExists} "$INSTDIR\${program}"
    ClearErrors
    FileOpen $2 "$INSTDIR\${program}" a
    ${If} ${Errors}
      StrCpy $Failed 1
    ${Else}
      FileClose $2
    ${EndIf}
  ${EndIf}
!macroend

!macro PICTURE size
  ${If} $Dark = 1
    File "/oname=$PLUGINSDIR\top.bmp" "${FROM}\dark-${size}.bmp"
  ${Else}
    File "/oname=$PLUGINSDIR\top.bmp" "${FROM}\light-${size}.bmp"
  ${EndIf}
!macroend

; What installing and removing share. NSIS wants the functions of the uninstaller by a name of their own.
!macro SHARED un
Function ${un}Begin
  ; Never another folder, neither by an option nor because the uninstaller was copied: files are deleted there.
  StrCpy $INSTDIR "$LOCALAPPDATA\Programs\${NAME}"

  ; Started "as administrator" it would install for that administrator, and the app itself refuses to run that way.
  ; -4: this process. 18: TokenElevationType, and 2: more rights than the other programs of this person.
  System::Call 'advapi32::GetTokenInformation(p -4, i 18, *i .r0, i 4, *i .r1)'
  ${If} $0 = 2
    MessageBox MB_OK|MB_ICONEXCLAMATION "${NAME} is only for you, and needs no administrator. Please open this file the usual way." /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}

  ; Windows forgets the name when this program ends, however it ends.
  System::Call 'kernel32::CreateMutexW(p 0, i 0, w "deskweave-installer") p .r1 ?e'
  Pop $0
  ${If} $0 = 183 ; it is there already
    FindWindow $0 "#32770" "${NAME}"
    ${If} $0 <> 0
    ${AndIfNot} ${Silent}
      System::Call 'user32::SetForegroundWindow(p r0)'
    ${Else}
      MessageBox MB_OK|MB_ICONEXCLAMATION "${NAME} is being installed or removed at this moment." /SD IDOK
    ${EndIf}
    SetErrorLevel 2
    Quit
  ${EndIf}

  StrCpy $Look "light"
  StrCpy $Dark 0
  ClearErrors
  ReadRegDWORD $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Themes\Personalize" "AppsUseLightTheme"
  ${IfNot} ${Errors}
  ${AndIf} $0 = 0
    StrCpy $Look "dark"
    StrCpy $Dark 1
  ${EndIf}
  System::Call '*(i 12, i 0, p 0) p .r1' ; HIGHCONTRASTW
  System::Call 'user32::SystemParametersInfoW(i 66, i 12, p r1, i 0)'
  System::Call '*$1(i, i .r0)'
  System::Free $1
  IntOp $0 $0 & 1
  ${If} $0 = 1
    StrCpy $Look "contrast"
    StrCpy $Dark 0
    System::Call 'user32::GetSysColor(i 5) i .r0'
    ${If} $0 < 0x808080
      StrCpy $Dark 1
    ${EndIf}
  ${EndIf}

  InitPluginsDir
  System::Call 'user32::GetDpiForSystem() i .r0'
  ${If} $0 >= 180
    !insertmacro PICTURE 200
  ${ElseIf} $0 >= 156
    !insertmacro PICTURE 175
  ${ElseIf} $0 >= 132
    !insertmacro PICTURE 150
  ${ElseIf} $0 >= 108
    !insertmacro PICTURE 125
  ${Else}
    !insertmacro PICTURE 100
  ${EndIf}
FunctionEnd

; What does not belong to our own page. The three buttons stay as Windows draws them: it has no documented way to dark ones.
Function ${un}Colours
  ${If} $Look == "dark"
    System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i 20, *i 1, i 4)' ; the bar on top
  ${EndIf}
  ${If} $Look != "light"
    !insertmacro COLOUR $HWNDPARENT
    !insertmacro COLOUR $mui.Header.Background
    !insertmacro COLOUR $mui.Header.Text
    !insertmacro COLOUR $mui.Header.SubText
    !insertmacro COLOUR $mui.Header.Image
    !insertmacro COLOUR $mui.Branding.Background
    !insertmacro COLOUR $mui.Branding.Text
    ; The lines are always light. Without them it is calmer.
    GetDlgItem $0 $HWNDPARENT 1035
    ShowWindow $0 ${SW_HIDE}
    GetDlgItem $0 $HWNDPARENT 1036
    ShowWindow $0 ${SW_HIDE}
  ${EndIf}
FunctionEnd

Function ${un}Progress
  GetDlgItem $0 $HWNDPARENT 3 ; there is nothing to go back to
  ShowWindow $0 ${SW_HIDE}
  ${If} $Look != "light"
    ShowWindow $mui.Line.Standard ${SW_HIDE}
    FindWindow $0 "#32770" "" $HWNDPARENT
    !insertmacro COLOUR $0
    GetDlgItem $1 $0 1006
    !insertmacro COLOUR $1
  ${EndIf}
  ${If} $Look == "dark"
    GetDlgItem $1 $0 1004
    System::Call 'uxtheme::SetWindowTheme(p r1, w " ", w " ")' ; a bar without a theme takes our colours
    SendMessage $1 ${PBM_SETBKCOLOR} 0 0x38322B
    SendMessage $1 ${PBM_SETBARCOLOR} 0 0x9A8A6B
  ${EndIf}
FunctionEnd

; Asks the programs to end, and waits. $Failed: they still run, and the person gave up.
Function ${un}EndPrograms
  ${Do}
    nsExec::Exec /TIMEOUT=10000 '"$Command" stop' ; keys are let go, files are closed
    Pop $0
    nsExec::Exec /TIMEOUT=10000 '"$SYSDIR\taskkill.exe" /im deskweave-ui.exe /im deskweave-media.exe' ; without /f: it only asks
    Pop $0
    ${For} $1 1 50
      StrCpy $Failed ""
      !insertmacro RUNS "deskweaved.exe"
      !insertmacro RUNS "deskweave-ui.exe"
      !insertmacro RUNS "deskweave.exe"
      !insertmacro RUNS "deskweave-media.exe"
      ${If} $Failed == ""
        Return
      ${EndIf}
      Sleep 200
    ${Next}
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "${NAME} is still running and does not end.$\r$\n$\r$\nChoose Quit in the menu of its icon beside the clock, then press Retry here. If that does not help, sign out of Windows and in again, and open this once more.$\r$\n$\r$\nNothing was changed so far." /SD IDCANCEL IDRETRY +2
    Return
  ${Loop}
FunctionEnd

; Old files out, new ones in. $Failed: another program holds one of them, all is as before, and the person gave up.
Function ${un}ChangePlaces
  !insertmacro FILES BRING_BACK ; an earlier time may have been cut off
  StrCpy $2 "" ; 1: what was left by an earlier time is gone
  StrCpy $3 "" ; 1: all old files are out, so what is in their place is new. Else it is old
  ${Do}
    ${For} $1 1 20
      StrCpy $Failed ""
      ${If} $2 == ""
        !insertmacro FILES CLEAR_OLD
        RMDir "${OLD}"
        ${If} ${FileExists} "${OLD}\*.*"
          StrCpy $Failed 1
        ${Else}
          StrCpy $2 1
        ${EndIf}
      ${EndIf}
      CreateDirectory "${OLD}"
      ${If} $3 == ""
        !insertmacro FILES TAKE
        ${If} $Failed == ""
          StrCpy $3 1
        ${EndIf}
      ${EndIf}
      !insertmacro FILES PUT
      ${If} $Failed == ""
        Return
      ${EndIf}
      Sleep 500 ; a virus scanner looks at new files for a moment
    ${Next}
    ${For} $1 1 20
      ${If} $3 == 1
        StrCpy $0 ""
        !insertmacro FILES PUT_BACK
        ${If} $0 == ""
          StrCpy $3 ""
        ${EndIf}
      ${EndIf}
      ${If} $3 == ""
        !insertmacro FILES BRING_BACK
      ${EndIf}
      RMDir "${OLD}" ; only if it is empty
      ${IfNot} ${FileExists} "${OLD}\*.*"
        ${ExitFor}
      ${EndIf}
      Sleep 200
    ${Next}
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Another program holds a file in$\r$\n$INSTDIR$\r$\n$\r$\nIt may be a virus scanner. Wait a moment, then press Retry.$\r$\n$\r$\nNothing was changed so far." /SD IDCANCEL IDRETRY +2
    ${Break}
  ${Loop}
  !insertmacro FILES BRING_BACK ; as many as can, if not all could go back
FunctionEnd

; Nothing has changed, but the app was asked to end.
Function ${un}OpenAgain
  SetOutPath "$PROFILE" ; the app starts there: nobody then holds our own folder
  ${IfNot} ${Silent}
  ${AndIf} ${FileExists} "$INSTDIR\deskweave-ui.exe"
    Exec '"$INSTDIR\deskweave-ui.exe"'
  ${EndIf}
FunctionEnd
!macroend
!insertmacro SHARED ""
!insertmacro SHARED "un."

; The upper part of both pages: the picture, a line in large letters, and what happens.
!macro PAGE un title text button
  Call ${un}muiPageLoadFullWindow
  ${If} $Look != "light"
    ShowWindow $mui.Line.FullWindow ${SW_HIDE}
  ${EndIf}
  nsDialogs::Create 1044
  Pop $0
  !insertmacro COLOUR $0
  ${NSD_CreateBitmap} 0 0 100% 116u ""
  Pop $Picture
  ${NSD_SetImage} $Picture "$PLUGINSDIR\top.bmp" $Image
  ${NSD_CreateLabel} 20u 126u 295u 16u "${title}"
  Pop $1
  CreateFont $Font "Segoe UI" 14 600
  SendMessage $1 ${WM_SETFONT} $Font 1
  !insertmacro COLOUR $1
  ${NSD_CreateLabel} 20u 146u 295u 26u "${text}"
  Pop $1
  !insertmacro COLOUR $1
  GetDlgItem $1 $HWNDPARENT 1
  SendMessage $1 ${WM_SETTEXT} 0 "STR:${button}"
!macroend

Function .onInit
  Call Begin
  ReadRegStr $Before HKCU "${ENTRY}" "DisplayVersion"
FunctionEnd

Function Start
  ${If} $Before == ""
    StrCpy $2 "${NAME} comes to this computer."
    StrCpy $3 "Only for you, and no administrator is needed. It opens when it is ready."
  ${Else}
    StrCpy $2 "${NAME} ${VERSION} takes the place of $Before."
    ${If} $Before == ${VERSION}
      StrCpy $2 "${NAME} ${VERSION} is here already."
    ${EndIf}
    StrCpy $3 "${NAME} closes for a moment, and what it is sending stops. Your settings and your devices stay. It opens again when it is ready."
  ${EndIf}
  !insertmacro PAGE "" $2 $3 "Install"
  nsDialogs::Show
  Call muiPageUnloadFullWindow
  ${NSD_FreeImage} $Image
FunctionEnd

; Ends here, with nothing changed.
Function GiveUp
  SetOutPath "$PROFILE" ; a folder cannot be deleted while somebody is in it
  !insertmacro FILES CLEAR_NEW
  RMDir "${NEW}"
  RMDir "$INSTDIR" ; only if it is empty
  SetErrorLevel 2
  Quit
FunctionEnd

Function .onInstFailed ; NSIS itself found an error, and has shown it
  SetOutPath "$PROFILE"
  !insertmacro FILES CLEAR_NEW
  RMDir "${NEW}"
  RMDir "$INSTDIR"
FunctionEnd

Section
  SetDetailsPrint none
  !insertmacro FILES BRING_BACK ; an earlier time may have been cut off, and this one may give up before the files change places
  ; Twice: for a moment the old files are there, too, and the last step should not be the one that finds no room.
  IntOp $2 ${KB} / 512
  System::Call 'kernel32::GetDiskFreeSpaceExW(w "$LOCALAPPDATA", *l .r1, p 0, p 0) i .r0'
  System::Int64Op $1 / 1048576
  Pop $1
  ${If} $0 <> 0
  ${AndIf} $1 < $2
    MessageBox MB_OK|MB_ICONEXCLAMATION "${NAME} needs $2 MB of free space on this disk, and only $1 MB are free. Make some room, then open this file again.$\r$\n$\r$\nNothing was changed." /SD IDOK
    Call GiveUp
  ${EndIf}

  !insertmacro FILES CLEAR_NEW ; of an earlier time that was cut off
  ClearErrors
  SetOutPath "${NEW}"
  File "${FROM}\deskweaved.exe"
  File "${FROM}\deskweave.exe"
  File "${FROM}\deskweave-ui.exe"
  File "${FROM}\licence.txt"
  File "${FROM}\licences.txt"
  File "${FROM}\font-license.txt"
  WriteUninstaller "${NEW}\uninstall.exe"
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONEXCLAMATION "This cannot be written:$\r$\n$INSTDIR$\r$\n$\r$\nA protection program or an organisation may not allow it. Nothing was changed." /SD IDOK
    Call GiveUp
  ${EndIf}
  SetOutPath "$PROFILE" ; also where the app starts: nobody then holds our own folder

  StrCpy $Command "${NEW}\deskweave.exe" ; the first time there is no other, and a copy may run from elsewhere
  Call EndPrograms
  ${If} $Failed == ""
    Call ChangePlaces
  ${EndIf}
  ${If} $Failed != ""
    Call OpenAgain
    Call GiveUp
  ${EndIf}
  RMDir "${NEW}"
  !insertmacro FILES CLEAR_OLD
  RMDir "${OLD}"

  WriteRegStr HKCU "${ENTRY}" "DisplayName" "${NAME}"
  WriteRegStr HKCU "${ENTRY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${ENTRY}" "DisplayIcon" "$INSTDIR\deskweave-ui.exe"
  WriteRegStr HKCU "${ENTRY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${ENTRY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${ENTRY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegStr HKCU "${ENTRY}" "URLInfoAbout" "https://github.com/withweave/weave"
  WriteRegDWORD HKCU "${ENTRY}" "EstimatedSize" ${KB}
  WriteRegDWORD HKCU "${ENTRY}" "NoModify" 1
  WriteRegDWORD HKCU "${ENTRY}" "NoRepair" 1
  CreateShortcut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\deskweave-ui.exe"
SectionEnd

Function .onInstSuccess
  ${IfNot} ${Silent}
    Exec '"$INSTDIR\deskweave-ui.exe"'
  ${EndIf}
FunctionEnd

Function un.onInit
  Call un.Begin
FunctionEnd

Function un.Start
  !insertmacro PAGE "un." "${NAME} leaves this computer." \
    "The programs go, and the start at login. Your settings, the key of this computer and your paired devices stay for another time." "Remove"
  ${NSD_CreateCheckbox} 20u 174u 295u 12u "&Delete my settings, the key and the paired devices, too"
  Pop $Box
  ${If} $Look == "dark"
    System::Call 'uxtheme::SetWindowTheme(p $Box, w " ", w " ")' ; with a theme its text would stay black
  ${EndIf}
  !insertmacro COLOUR $Box
  nsDialogs::Show
  Call un.muiPageUnloadFullWindow
  ${NSD_FreeImage} $Image
FunctionEnd

Function un.Chosen
  ${NSD_GetState} $Box $AlsoSettings
FunctionEnd

Section Uninstall
  SetDetailsPrint none
  SetAutoClose true ; `AutoCloseWindow` counts only for the installer
  StrCpy $Command "$INSTDIR\deskweave.exe"
  Call un.EndPrograms
  ${If} $Failed == ""
    !insertmacro FILES CLEAR_NEW ; of an update that was cut off: else they would be put into place now
    RMDir "${NEW}"
    Call un.ChangePlaces
  ${EndIf}
  ${If} $Failed != ""
    Call un.OpenAgain
    SetErrorLevel 2
    Quit
  ${EndIf}

  ; The start at login, but not that of a copy somewhere else.
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${NAME}"
  ${If} $0 == '"$INSTDIR\deskweaved.exe"'
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${NAME}"
  ${EndIf}
  Delete "$SMPROGRAMS\${NAME}.lnk"
  DeleteRegKey HKCU "${ENTRY}"
  System::Call 'userenv::DeleteAppContainerProfile(w "deskweave.view")' ; of the view of another screen (`start.rs`)
  ${If} $AlsoSettings = ${BST_CHECKED}
    SetOutPath "$LOCALAPPDATA"
    nsExec::Exec '"$SYSDIR\cmd.exe" /d /c rmdir /s /q deskweave' ; it does not go through links
    Pop $0
    ${If} ${FileExists} "$LOCALAPPDATA\deskweave\*.*"
      MessageBox MB_OK|MB_ICONEXCLAMATION "Not all settings could be deleted. Please delete this folder yourself:$\r$\n$LOCALAPPDATA\deskweave" /SD IDOK
    ${EndIf}
  ${EndIf}
  ${For} $1 1 20
    !insertmacro FILES CLEAR_OLD
    RMDir "${OLD}"
    ${IfNot} ${FileExists} "${OLD}\*.*"
      ${ExitFor}
    ${EndIf}
    Sleep 500
  ${Next}
  ${If} ${FileExists} "${OLD}\*.*"
    MessageBox MB_OK|MB_ICONEXCLAMATION "${NAME} is removed. Another program still holds a file, so please delete this folder later:$\r$\n${OLD}" /SD IDOK
  ${EndIf}
  RMDir "$INSTDIR" ; only if it is empty: somebody may have put a file there
SectionEnd
