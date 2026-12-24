import { useEffect, useRef } from "react";

/** open 값에 맞춰 <dialog>를 모달로 열고 닫는다. */
export function useModalDialog(open: boolean) {
  const dialogRef = useRef<HTMLDialogElement | null>(null);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) {
      return;
    }

    if (open) {
      if (!dialog.open) {
        if (typeof dialog.showModal === "function") {
          dialog.showModal();
        } else {
          // jsdom 등 showModal 미구현 환경용 폴백
          dialog.setAttribute("open", "");
        }
      }
    } else if (dialog.open) {
      if (typeof dialog.close === "function") {
        dialog.close();
      } else {
        dialog.removeAttribute("open");
      }
    }
  }, [open]);

  return dialogRef;
}

/** 확인 대화상자가 열려 있는 동안에는 편집·재생 단축키를 처리하지 않는다. */
export function isModalDialogOpen(): boolean {
  return document.querySelector("dialog[open]") !== null;
}
