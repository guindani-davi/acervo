; Ganchos do instalador do Acervo (NSIS, gerado pelo Tauri). Ver docs/PLANO.md §5.6.
;
; O instalador do Tauri também roda o desinstalador da versão antiga ao atualizar ou
; reinstalar. Nesses casos ele roda o desinstalador da própria pasta do app ($EXEDIR igual a
; $INSTDIR, ou com /UPDATE); numa desinstalação de verdade o NSIS copia o desinstalador para uma
; pasta temporária. Desfazer a pasta e tirar a exclusão do Defender só acontece no segundo caso.

!define ACERVO_KEY "Software\Acervo"
!define ACERVO_FOLDER "$PROFILE\Acervo"

!macro NSIS_HOOK_POSTINSTALL
  ${If} $UpdateMode <> 1
  ${AndIfNot} ${Silent}
    ReadRegStr $0 HKCU "${ACERVO_KEY}" "DefenderAsked"
    ${If} $0 != "1"
      WriteRegStr HKCU "${ACERVO_KEY}" "DefenderAsked" "1"
      MessageBox MB_YESNO|MB_ICONQUESTION "Excluir a pasta Acervo da verificação do Windows Defender? (recomendado)$\r$\n$\r$\nSem isso, o Defender lê cada arquivo inteiro ao abrir, e todo arquivo que está só na nuvem é baixado por completo antes de abrir (um jogo de 4 GB, por exemplo). Com a exclusão, só os trechos lidos são baixados.$\r$\n$\r$\nO Windows vai pedir permissão de administrador. Arquivos da pasta Acervo deixam de ser verificados ao abrir." IDYES acervo_exclude IDNO acervo_skip
      acervo_exclude:
        ExecShellWait "runas" "powershell.exe" '-NoProfile -WindowStyle Hidden -Command "Add-MpPreference -ExclusionPath $\'${ACERVO_FOLDER}$\'"' SW_HIDE
        WriteRegStr HKCU "${ACERVO_KEY}" "DefenderExcluded" "1"
      acervo_skip:
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
  ${AndIf} $EXEDIR != $INSTDIR
    ; O app precisa estar fechado para desfazer o registro da pasta.
    !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
    ${If} $DeleteAppDataCheckboxState = 1
      ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --uninstall --purge'
    ${Else}
      ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --uninstall'
    ${EndIf}

    ReadRegStr $0 HKCU "${ACERVO_KEY}" "DefenderExcluded"
    ${If} $0 == "1"
    ${AndIfNot} ${Silent}
      MessageBox MB_YESNO|MB_ICONQUESTION "Tirar a exclusão da pasta Acervo do Windows Defender?$\r$\n$\r$\nO Windows vai pedir permissão de administrador." IDNO acervo_keep
        ExecShellWait "runas" "powershell.exe" '-NoProfile -WindowStyle Hidden -Command "Remove-MpPreference -ExclusionPath $\'${ACERVO_FOLDER}$\'"' SW_HIDE
        DeleteRegValue HKCU "${ACERVO_KEY}" "DefenderExcluded"
      acervo_keep:
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
  ${AndIf} $EXEDIR != $INSTDIR
  ${AndIf} $DeleteAppDataCheckboxState = 1
    ; Config e contas, índice e log. A pasta Acervo com os arquivos baixados fica.
    RMDir /r "$APPDATA\Acervo"
    RMDir /r "$LOCALAPPDATA\Acervo\data"
    RMDir "$LOCALAPPDATA\Acervo"
    DeleteRegKey HKCU "${ACERVO_KEY}"
  ${EndIf}
!macroend
