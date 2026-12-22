import { computed, Injectable, inject, signal } from '@angular/core';
import { rxResource } from '@angular/core/rxjs-interop';
import { IpcError } from '../../../core/ipc/ipc-error';
import { IAccountsApi } from '../data/i.accounts.api';

interface Location {
  readonly accountId: string;
  readonly path: string;
}

/** A pasta aberta na tela de uma conta. */
@Injectable()
export class FolderStore {
  private readonly api = inject(IAccountsApi);
  private readonly location = signal<Location | null>(null);

  private readonly listingResource = rxResource({
    params: () => this.location() ?? undefined,
    stream: ({ params }) => this.api.listFolder(params.accountId, params.path),
  });

  public readonly entries = computed(() => this.listingResource.value()?.entries ?? []);
  public readonly isLoading = this.listingResource.isLoading;
  public readonly error = computed(() => {
    const error = this.listingResource.error();
    return error ? IpcError.from(error) : null;
  });

  public open(accountId: string, path: string): void {
    this.location.set({ accountId, path });
  }

  public refresh(): void {
    this.listingResource.reload();
  }
}
