; 앱에서 업데이트하면 설치 프로그램이 실행된 뒤에 앱이 종료된다.
; 종료 중인 앱을 강제로 닫으려 하면 실패해 설치가 중단되므로, 실행 파일이 풀릴 때까지 최대 10초 기다린다.
!macro NSIS_HOOK_PREINSTALL
  ${If} $UpdateMode = 1
  ${AndIf} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    StrCpy $R9 0
    ${Do}
      ClearErrors
      FileOpen $R8 "$INSTDIR\${MAINBINARYNAME}.exe" a
      ${IfNot} ${Errors}
        FileClose $R8
        ${ExitDo}
      ${EndIf}
      Sleep 200
      IntOp $R9 $R9 + 1
    ${LoopUntil} $R9 >= 50
  ${EndIf}
!macroend
