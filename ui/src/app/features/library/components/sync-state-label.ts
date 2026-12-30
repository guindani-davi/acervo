import { formatNumber } from '@angular/common';
import { Component, computed, inject, input, LOCALE_ID } from '@angular/core';
import type { SyncStatus } from '../../../core/ipc/bindings/SyncStatus';
import { formatRelative } from '../../../core/formatting/relative-time';

/** A situação da sincronização de uma conta, numa linha. */
@Component({
  selector: 'app-sync-state-label',
  template: `
    <span class="inline-flex items-center gap-2" [class]="tone()">
      @if (status().state.kind === 'syncing') {
        <span class="loading loading-spinner loading-xs" aria-hidden="true"></span>
      }
      {{ text() }}
    </span>
  `,
})
export class SyncStateLabel {
  private readonly locale = inject(LOCALE_ID);
  public readonly status = input.required<SyncStatus>();
  public readonly now = input.required<number>();

  protected readonly text = computed(() => {
    const { state, lastSyncAt } = this.status();
    switch (state.kind) {
      case 'syncing': {
        const verb = state.resync ? 'Ressincronizando' : 'Sincronizando';
        return state.itemsSeen > 0
          ? `${verb} · ${formatNumber(state.itemsSeen, this.locale)} itens lidos`
          : verb;
      }
      case 'needsLogin':
        return 'Acesso expirado';
      case 'baseMissing':
        return state.movedTo === null ? 'Sem a pasta Acervo' : 'Pasta Acervo renomeada';
      case 'error':
        return state.message;
      case 'idle':
        return lastSyncAt === null
          ? 'Aguardando'
          : `Em dia · ${formatRelative(lastSyncAt, this.now())}`;
    }
  });

  protected readonly tone = computed(() => {
    switch (this.status().state.kind) {
      case 'needsLogin':
      case 'baseMissing':
        return 'text-warning';
      case 'error':
        return 'text-error';
      default:
        return 'text-secondary-ink';
    }
  });
}
