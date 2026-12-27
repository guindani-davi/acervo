import { DatePipe } from '@angular/common';
import { Component, inject } from '@angular/core';
import { RouterLink } from '@angular/router';
import { BytesPipe } from '../../../../core/formatting/bytes.pipe';
import { formatRelative } from '../../../../core/formatting/relative-time';
import type { Transfer } from '../../../../core/ipc/bindings/Transfer';
import { ActivityStore } from '../../state/activity.store';
import { SyncStore } from '../../state/sync.store';

/**
 * Atividade: o que a pasta do Acervo está baixando, quanto cada programa já puxou da nuvem e os
 * últimos downloads. Serve para ver se um programa lê só o começo dos arquivos ou eles inteiros.
 */
@Component({
  selector: 'app-activity',
  imports: [DatePipe, BytesPipe, RouterLink],
  providers: [ActivityStore],
  templateUrl: './activity.html',
})
export class Activity {
  protected readonly store = inject(ActivityStore);
  protected readonly sync = inject(SyncStore);

  protected name(path: string): string {
    return path.split('/').at(-1) ?? path;
  }

  protected folder(path: string): string {
    return path.split('/').slice(0, -1).join('/');
  }

  protected percent(transfer: Transfer): number {
    const size = transfer.end - transfer.start;
    return size > 0 ? Math.min(100, Math.round((transfer.bytesDone / size) * 100)) : 100;
  }

  /** Parte do arquivo que o trecho representa, para ver leituras parciais de relance. */
  protected share(transfer: Transfer): string {
    if (transfer.direction === 'upload') return 'enviado';
    if (transfer.fileSize === 0) return '';
    const share = ((transfer.end - transfer.start) / transfer.fileSize) * 100;
    if (share >= 99.5) return 'arquivo inteiro';
    return share < 1 ? 'menos de 1% do arquivo' : `${Math.round(share)}% do arquivo`;
  }

  protected when(transfer: Transfer): string {
    return formatRelative(transfer.finishedAt ?? transfer.startedAt, this.sync.now());
  }

  protected ago(at: number): string {
    return formatRelative(at, this.sync.now());
  }
}
