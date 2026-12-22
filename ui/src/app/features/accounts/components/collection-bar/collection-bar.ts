import { Component, computed, input } from '@angular/core';
import { BytesPipe } from '../../../../core/formatting/bytes.pipe';
import type { AccountSummary } from '../../../../core/ipc/bindings/AccountSummary';
import { swatchFor } from '../../../../ui/account-swatch';

interface Segment {
  readonly id: string;
  readonly email: string;
  readonly swatch: string;
  readonly used: number | null;
  /** Parte da capacidade total, de 0 a 100. */
  readonly percent: number;
}

/** O acervo inteiro numa barra: a capacidade somada e quanto cada conta ocupa dela. */
@Component({
  selector: 'app-collection-bar',
  imports: [BytesPipe],
  template: `
    <section
      class="rounded-box border border-base-300 bg-base-100 p-5"
      aria-labelledby="collection-title"
    >
      <header class="flex flex-wrap items-baseline justify-between gap-2">
        <h2 id="collection-title" class="text-base font-medium">Acervo</h2>
        <p class="tabular-nums">
          {{ used() | bytes }}
          <span class="text-secondary-ink"
            >de {{ total() | bytes }} · {{ free() | bytes }} livres</span
          >
        </p>
      </header>

      <div
        class="mt-4 flex h-3 gap-0.5 overflow-hidden rounded-full bg-base-200"
        role="img"
        [attr.aria-label]="label()"
      >
        @for (segment of segments(); track segment.id) {
          @if (segment.percent > 0) {
            <span class="h-full" [class]="segment.swatch" [style.width.%]="segment.percent"></span>
          }
        }
      </div>

      <ul class="mt-4 grid gap-x-6 gap-y-2 text-sm sm:grid-cols-2">
        @for (segment of segments(); track segment.id) {
          <li class="flex min-w-0 items-center gap-2">
            <span
              class="size-2.5 shrink-0 rounded-sm"
              [class]="segment.swatch"
              aria-hidden="true"
            ></span>
            <span class="truncate" [title]="segment.email">{{ segment.email }}</span>
            <span class="text-muted ml-auto shrink-0 tabular-nums">
              {{ segment.used === null ? 'sem dados' : (segment.used | bytes) }}
            </span>
          </li>
        }
      </ul>
    </section>
  `,
})
export class CollectionBar {
  public readonly accounts = input.required<readonly AccountSummary[]>();

  protected readonly total = computed(() =>
    this.accounts().reduce((sum, account) => sum + (account.quota?.total ?? 0), 0),
  );
  protected readonly used = computed(() =>
    this.accounts().reduce((sum, account) => sum + (account.quota?.used ?? 0), 0),
  );
  protected readonly free = computed(() => Math.max(this.total() - this.used(), 0));

  protected readonly segments = computed<Segment[]>(() => {
    const total = this.total();
    return this.accounts().map((account, index) => {
      const used = account.quota?.used ?? null;
      return {
        id: account.id,
        email: account.email,
        swatch: swatchFor(index),
        used,
        percent: used !== null && total > 0 ? (used / total) * 100 : 0,
      };
    });
  });

  protected readonly label = computed(
    () =>
      `Espaço usado no acervo: ${this.segments().length} contas, ${Math.round((this.used() / (this.total() || 1)) * 100)}% da capacidade somada`,
  );
}
