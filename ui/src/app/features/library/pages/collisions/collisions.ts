import { DatePipe } from '@angular/common';
import { Component, computed, inject } from '@angular/core';
import { rxResource } from '@angular/core/rxjs-interop';
import { RouterLink } from '@angular/router';
import { LucideCircleCheck } from '@lucide/angular';
import { BytesPipe } from '../../../../core/formatting/bytes.pipe';
import { IpcError } from '../../../../core/ipc/ipc-error';
import { swatchFor } from '../../../../ui/account-swatch';
import { ILibraryApi } from '../../data/i.library.api';
import { SyncStore } from '../../state/sync.store';

/**
 * Colisões: caminhos que existem em mais de uma conta. As contas deveriam se complementar,
 * então esta lista existe para confirmar que está vazia (e achar o que sobrou se não estiver).
 */
@Component({
  selector: 'app-collisions',
  imports: [DatePipe, RouterLink, BytesPipe, LucideCircleCheck],
  templateUrl: './collisions.html',
})
export class Collisions {
  private readonly api = inject(ILibraryApi);
  private readonly sync = inject(SyncStore);

  private readonly reportResource = rxResource({
    params: () => this.sync.version(),
    stream: () => this.api.collisions(),
  });

  protected readonly report = computed(() => this.reportResource.value() ?? null);
  protected readonly error = computed(() => {
    const error = this.reportResource.error();
    return error ? IpcError.from(error) : null;
  });

  protected email(id: string): string {
    return this.report()?.accounts.find((account) => account.id === id)?.email ?? id;
  }

  protected swatch(id: string): string {
    const index = this.report()?.accounts.findIndex((account) => account.id === id) ?? 0;
    return swatchFor(Math.max(index, 0));
  }

  protected parentOf(path: string): string {
    return path.split('/').slice(0, -1).join('/');
  }
}
