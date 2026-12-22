import { DecimalPipe } from '@angular/common';
import { Component, computed, inject } from '@angular/core';
import { RouterLink } from '@angular/router';
import { LucideFolderOpen, LucideRefreshCw, LucideTriangleAlert } from '@lucide/angular';
import { BytesPipe } from '../../../../core/formatting/bytes.pipe';
import { swatchFor } from '../../../../ui/account-swatch';
import { SyncStateLabel } from '../../components/sync-state-label';
import { SyncStore } from '../../state/sync.store';

/** Início: o tamanho do acervo, a sincronização de cada conta e o que pede atenção. */
@Component({
  selector: 'app-home',
  imports: [
    DecimalPipe,
    RouterLink,
    BytesPipe,
    SyncStateLabel,
    LucideFolderOpen,
    LucideRefreshCw,
    LucideTriangleAlert,
  ],
  templateUrl: './home.html',
})
export class Home {
  protected readonly sync = inject(SyncStore);
  protected readonly swatchFor = swatchFor;

  /** Linhas por conta: números do índice com a situação da sincronização. */
  protected readonly rows = computed(() => {
    const overview = this.sync.overview();
    return this.sync.statuses().map((status, index) => ({
      status,
      swatch: swatchFor(index),
      counts: overview?.accounts.find((account) => account.accountId === status.accountId),
    }));
  });

  protected readonly attention = computed(() =>
    this.sync
      .statuses()
      .filter((status) => ['needsLogin', 'baseMissing', 'error'].includes(status.state.kind)),
  );
}
