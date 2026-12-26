; Streamline Studio NSIS Installer Hooks
; Registers Streamline Studio as a Power BI Desktop External Tool (DaxStudio#1505).
; Security: Only registers in machine-wide CommonProgramFiles when installed under Program Files
; (avoids pointing a system-wide entry at a user-writable %LOCALAPPDATA% path on multi-user PCs).

!macro NSIS_HOOK_POSTINSTALL
  !define _PBI_ID ${__LINE__}
  Push $R0
  Push $R1
  Push $R2
  Push $R3
  Push $R4
  Push $R5
  Push $R6
  ClearErrors

  ; Skip machine-wide registration for per-user installs under %LOCALAPPDATA%
  StrLen $R4 "$PROGRAMFILES64\"
  StrCpy $R5 "$INSTDIR" $R4
  StrCmp $R5 "$PROGRAMFILES64\" pbi_machine_ok_${_PBI_ID} pbi_check_pf32_${_PBI_ID}
  pbi_check_pf32_${_PBI_ID}:
    StrLen $R4 "$PROGRAMFILES\"
    StrCpy $R5 "$INSTDIR" $R4
    StrCmp $R5 "$PROGRAMFILES\" pbi_machine_ok_${_PBI_ID} skip_pbi_write_${_PBI_ID}

  pbi_machine_ok_${_PBI_ID}:
  ; Resolve CommonProgramFiles (64-bit preferred, fallback to 32-bit)
  StrCpy $R0 "$COMMONFILES64"
  StrCmp $R0 "" 0 pbi_has_cf_${_PBI_ID}
    StrCpy $R0 "$COMMONFILES"
  pbi_has_cf_${_PBI_ID}:
  StrCmp $R0 "" skip_pbi_write_${_PBI_ID}

  ; Escape backslashes in $INSTDIR so the JSON "path" value is strictly valid JSON
  StrCpy $R2 "$INSTDIR\streamline-studio.exe"
  IfFileExists "$R2" 0 skip_pbi_write_${_PBI_ID}
  StrCpy $R3 ""
  StrLen $R4 $R2
  StrCpy $R5 0
  loop_escape_pbi_${_PBI_ID}:
    IntCmp $R5 $R4 done_escape_pbi_${_PBI_ID} 0 done_escape_pbi_${_PBI_ID}
    StrCpy $R6 $R2 1 $R5
    StrCmp $R6 "\" 0 not_bs_pbi_${_PBI_ID}
      StrCpy $R3 "$R3\\"
      Goto next_ch_pbi_${_PBI_ID}
    not_bs_pbi_${_PBI_ID}:
      StrCpy $R3 "$R3$R6"
    next_ch_pbi_${_PBI_ID}:
      IntOp $R5 $R5 + 1
      Goto loop_escape_pbi_${_PBI_ID}
  done_escape_pbi_${_PBI_ID}:

  StrCpy $R0 "$R0\Microsoft Shared\Power BI Desktop\External Tools"
  CreateDirectory "$R0"
  FileOpen $R1 "$R0\streamline-studio.pbitool.json" w
  IfErrors skip_pbi_write_${_PBI_ID}
    FileWriteUTF16LE /BOM $R1 '{$\r$\n'
    FileWriteUTF16LE $R1 '  "version": "1.0.0",$\r$\n'
    FileWriteUTF16LE $R1 '  "name": "Streamline Studio",$\r$\n'
    FileWriteUTF16LE $R1 '  "description": "Pure-Rust DAX Studio, VertiPaq Analyzer (.vpax), Server Timings & 13-Engine SQL Studio",$\r$\n'
    FileWriteUTF16LE $R1 '  "path": "$R3",$\r$\n'
    FileWriteUTF16LE $R1 '  "arguments": "--server \"%server%\" --database \"%database%\""$\r$\n'
    FileWriteUTF16LE $R1 '}$\r$\n'
    FileClose $R1
  skip_pbi_write_${_PBI_ID}:
  ClearErrors
  Pop $R6
  Pop $R5
  Pop $R4
  Pop $R3
  Pop $R2
  Pop $R1
  Pop $R0
  !undef _PBI_ID
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  !define _PBI_UN_ID ${__LINE__}
  Push $R0
  ClearErrors
  StrCpy $R0 "$COMMONFILES64"
  StrCmp $R0 "" 0 pbi_un_cf_${_PBI_UN_ID}
    StrCpy $R0 "$COMMONFILES"
  pbi_un_cf_${_PBI_UN_ID}:
  StrCmp $R0 "" pbi_un_done_${_PBI_UN_ID}
    Delete "$R0\Microsoft Shared\Power BI Desktop\External Tools\streamline-studio.pbitool.json"
  pbi_un_done_${_PBI_UN_ID}:
  ClearErrors
  Pop $R0
  !undef _PBI_UN_ID
!macroend
