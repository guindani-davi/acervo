import { Component, computed, input } from '@angular/core';
import type { AccountRef } from '../../../core/ipc/bindings/AccountRef';
import { swatchFor } from '../../../ui/account-swatch';

/** Marcadores das contas onde um item está, com as mesmas cores da tela Contas. */
@Component({
  selector: 'app-account-marks',
  template: `
    <span class="inline-flex items-center gap-1" [attr.title]="label()" [attr.aria-label]="label()">
      @for (mark of marks(); track mark.id) {
        <span class="size-2 rounded-[2px]" [class]="mark.swatch"></span>
      }
    </span>
  `,
})
export class AccountMarks {
  /** As contas conectadas, na ordem da tela Contas. */
  public readonly accounts = input.required<readonly AccountRef[]>();
  /** IDs das contas onde o item está. */
  public readonly ids = input.required<readonly string[]>();

  protected readonly marks = computed(() =>
    this.ids().map((id) => ({
      id,
      swatch: swatchFor(
        Math.max(
          this.accounts().findIndex((account) => account.id === id),
          0,
        ),
      ),
    })),
  );

  protected readonly label = computed(() =>
    this.ids()
      .map((id) => this.accounts().find((account) => account.id === id)?.email ?? id)
      .join(', '),
  );
}
