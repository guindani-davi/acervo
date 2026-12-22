import { Component, type ElementRef, effect, inject, viewChild } from '@angular/core';
import { ConfirmService } from './confirm.service';

/** O modal das confirmações; fica uma vez na raiz do app. */
@Component({
  selector: 'app-confirm-dialog',
  template: `
    <dialog #dialog class="modal modal-bottom sm:modal-middle" (close)="confirm.answer(false)">
      <div class="modal-box">
        <p class="text-base">{{ confirm.request()?.message }}</p>
        <div class="modal-action">
          <button class="btn" type="button" (click)="confirm.answer(false)">Cancelar</button>
          <button class="btn btn-primary" type="button" (click)="confirm.answer(true)">
            {{ confirm.request()?.confirmLabel }}
          </button>
        </div>
      </div>
      <form method="dialog" class="modal-backdrop">
        <button type="submit" aria-label="Cancelar">Cancelar</button>
      </form>
    </dialog>
  `,
})
export class ConfirmDialog {
  protected readonly confirm = inject(ConfirmService);
  private readonly dialog = viewChild.required<ElementRef<HTMLDialogElement>>('dialog');

  public constructor() {
    effect(() => {
      const dialog = this.dialog().nativeElement;
      const open = this.confirm.request() !== null;
      if (open && !dialog.open) dialog.showModal?.();
      if (!open && dialog.open) dialog.close();
    });
  }
}
