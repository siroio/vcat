; Compile with build-installer.ps1 from the repository root.
Unicode true
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor /SOLID lzma
AllowSkipFiles off
Name "vcat ${VERSION}"
OutFile "${OUTPUT}"

!include "MUI2.nsh"
!include "x64.nsh"
!include "${PAYLOAD}"

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\vcat"
!define MUI_ICON "assets\vcat.ico"
!define MUI_UNICON "assets\vcat.ico"
!define MUI_WELCOMEPAGE_TEXT "$(Welcome)"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\vcat-start.exe"
!define MUI_FINISHPAGE_RUN_NOTCHECKED
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Japanese"

VIProductVersion "${NUMERIC_VERSION}"
VIAddVersionKey "ProductName" "vcat"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "vcat Setup (Windows x64)"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright vcat contributors"

LangString Welcome ${LANG_ENGLISH} "This will install vcat ${VERSION} for your account in:$\r$\n$\r$\n$INSTDIR$\r$\n$\r$\nClose vcat before continuing. Your settings will be preserved."
LangString Welcome ${LANG_JAPANESE} "このアカウント用に vcat ${VERSION} を次の場所へインストールします。$\r$\n$\r$\n$INSTDIR$\r$\n$\r$\n先に vcat を終了してください。設定はそのまま残ります。"
LangString WrongArch ${LANG_ENGLISH} "vcat requires Windows x64."
LangString WrongArch ${LANG_JAPANESE} "vcat には x64 版の Windows が必要です。"
LangString Busy ${LANG_ENGLISH} "Close vcat and any other vcat installer, then try again."
LangString Busy ${LANG_JAPANESE} "vcat と他の vcat セットアップを終了してから、もう一度お試しください。"
LangString Conflict ${LANG_ENGLISH} "Another installation uses this location. Check $INSTDIR and the vcat shortcut in the Start menu."
LangString Conflict ${LANG_JAPANESE} "同じ場所に既存のファイルがあります。$INSTDIR とスタートメニューの vcat ショートカットを確認してください。"
LangString Failed ${LANG_ENGLISH} "Could not update vcat. Check write permissions and free space, then try again."
LangString Failed ${LANG_JAPANESE} "vcat を変更できません。書き込み権限と空き容量を確認してから、もう一度お試しください。"

!macro Stop Message
    MessageBox MB_OK|MB_ICONSTOP "$(${Message})" /SD IDOK
    SetErrorLevel 2
    Abort
!macroend

!macro Init
    SetShellVarContext current
    SetRegView 64
    ; Keep /D and _?= from redirecting file deletion to an unrelated directory.
    StrCpy $INSTDIR "$LOCALAPPDATA\Programs\vcat"
    System::Call 'kernel32::CreateMutexW(p 0, i 0, w "Local\io.github.siroio.vcat.setup") p .r0 ?e'
    Pop $1
    ${If} $0 == 0
    ${OrIf} $1 == 183
        !insertmacro Stop Busy
    ${EndIf}
!macroend

Function .onInit
    ${IfNot} ${IsNativeAMD64}
        !insertmacro Stop WrongArch
    ${EndIf}
    !insertmacro Init
FunctionEnd

Function un.onInit
    !insertmacro Init
FunctionEnd

; Check every existing file before writing or deleting the first one. Opening
; for append leaves contents intact and fails when vcat is in use.
!macro CheckFile Source Dir Name
    ${If} ${FileExists} "$INSTDIR${Dir}\${Name}"
        ${If} $1 != $INSTDIR
            !insertmacro Stop Conflict
        ${EndIf}
        ClearErrors
        FileOpen $0 "$INSTDIR${Dir}\${Name}" a
        ${If} ${Errors}
            !insertmacro Stop Busy
        ${EndIf}
        FileClose $0
    ${EndIf}
!macroend

!macro InstallFile Source Dir Name
    SetOutPath "$INSTDIR${Dir}"
    File "${Source}"
!macroend

!macro DeleteFile Source Dir Name
    Delete "$INSTDIR${Dir}\${Name}"
!macroend

Section "vcat"
    ReadRegStr $1 HKCU "${UNINSTALL_KEY}" "InstallLocation"
    ${If} $1 != ""
    ${AndIf} $1 != $INSTDIR
        !insertmacro Stop Conflict
    ${EndIf}
    ${If} $1 != $INSTDIR
    ${AndIf} ${FileExists} "$SMPROGRAMS\vcat.lnk"
        !insertmacro Stop Conflict
    ${EndIf}
    !insertmacro CheckFile "" "" "Uninstall.exe"
    !insertmacro Payload CheckFile

    ; Record ownership before extraction so a failed first install can be retried.
    ClearErrors
    WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
    ${If} ${Errors}
        !insertmacro Stop Failed
    ${EndIf}
    !insertmacro Payload InstallFile
    SetOutPath "$INSTDIR"
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    CreateDirectory "$SMPROGRAMS"
    CreateShortcut "$SMPROGRAMS\vcat.lnk" "$INSTDIR\vcat-start.exe" "" "$INSTDIR\vcat.exe" 0
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "vcat"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\vcat.exe,0"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" ${SIZE_KB}
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
    ${If} ${Errors}
        !insertmacro Stop Failed
    ${EndIf}
SectionEnd

Section "Uninstall"
    ReadRegStr $1 HKCU "${UNINSTALL_KEY}" "InstallLocation"
    ${If} $1 != $INSTDIR
        !insertmacro Stop Conflict
    ${EndIf}
    !insertmacro Payload CheckFile

    ClearErrors
    !insertmacro Payload DeleteFile
    Delete "$SMPROGRAMS\vcat.lnk"
    ${If} ${Errors}
        !insertmacro Stop Failed
    ${EndIf}
    Delete "$INSTDIR\Uninstall.exe"
    ${If} ${Errors}
        !insertmacro Stop Failed
    ${EndIf}
    DeleteRegKey HKCU "${UNINSTALL_KEY}"
    ${If} ${Errors}
        !insertmacro Stop Failed
    ${EndIf}
    ; Directory removal is deliberately non-recursive. Preserve all other files
    ; and the entire settings tree under Roaming AppData.
    !insertmacro RemoveEmptyNoticeDirectories
    RMDir "$INSTDIR"
    ClearErrors
SectionEnd
