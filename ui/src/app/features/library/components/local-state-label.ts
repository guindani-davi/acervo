import { Component, computed, input } from '@angular/core';
import { LucideCloud, LucideHardDrive, LucidePin } from '@lucide/angular';
import type { LocalState } from '../../../core/ipc/bindings/LocalState';
import { formatBytes } from '../../../core/formatting/bytes';

/** Quanto de um item está no computador, numa linha curta. */
@Component({
  selector: 'app-local-state-label',
  imports: [LucideCloud, LucideHardDrive, LucidePin],
  template: `
    @if (state(); as state) {
      <span class="inline-flex items-center gap-1.5 whitespace-nowrap text-sm" [class]="tone()">
        @switch (state.kind) {
          @case ('pinned') {
            <svg lucidePin class="size-3.5 shrink-0" aria-hidden="true"></svg>
          }
          @case ('cloud') {
            <svg lucideCloud class="size-3.5 shrink-0" aria-hidden="true"></svg>
          }
          @default {
            <svg lucideHardDrive class="size-3.5 shrink-0" aria-hidden="true"></svg>
          }
        }
        {{ text() }}
      </span>
    } @else {
      <span class="text-muted text-sm" title="Sem informação para este item">—</span>
    }
  `,
})
export class LocalStateLabel {
  public readonly state = input.required<LocalState | null>();

  protected readonly text = computed(() => {
    const state = this.state();
    switch (state?.kind) {
      case 'cloud':
        return 'Só na nuvem';
      case 'partial':
        return `Parcial · ${formatBytes(state.bytes)}`;
      case 'local':
        return 'No computador';
      case 'pinned':
        return 'Fixado';
      default:
        return '';
    }
  });

  protected readonly tone = computed(() =>
    this.state()?.kind === 'cloud' ? 'text-muted' : 'text-secondary-ink',
  );
}
