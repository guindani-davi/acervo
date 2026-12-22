import { computed, Injectable, inject, signal } from '@angular/core';
import { rxResource } from '@angular/core/rxjs-interop';
import { firstValueFrom } from 'rxjs';
import type { AccountSummary } from '../../../core/ipc/bindings/AccountSummary';
import { errorMessageOf, IpcError } from '../../../core/ipc/ipc-error';
import { SyncStore } from '../../library/state/sync.store';
import { IAccountsApi } from '../data/i.accounts.api';

/** Contas conectadas e o login em andamento. */
@Injectable()
export class AccountsStore {
  private readonly api = inject(IAccountsApi);
  /** Avisado quando as contas mudam, para o acervo recarregar (ausente nos testes desta tela). */
  private readonly sync = inject(SyncStore, { optional: true });

  private readonly accountsResource = rxResource({ stream: () => this.api.list() });
  private readonly loggingIn = signal(false);

  public readonly accounts = computed(() => this.accountsResource.value() ?? []);
  public readonly isLoading = this.accountsResource.isLoading;
  public readonly hasLoaded = computed(() => this.accountsResource.hasValue());
  public readonly error = computed(() => {
    const error = this.accountsResource.error();
    return error ? errorMessageOf(error) : null;
  });
  public readonly isLoggingIn = this.loggingIn.asReadonly();

  public readonly needingLogin = computed(() =>
    this.accounts().filter((account) => account.status.kind === 'needsLogin'),
  );

  public refresh(): void {
    this.accountsResource.reload();
  }

  public find(accountId: string): AccountSummary | undefined {
    return this.accounts().find((account) => account.id === accountId);
  }

  /**
   * Abre o login no navegador e espera. Devolve a conta, ou `null` se a pessoa cancelou. Serve
   * também para entrar de novo numa conta que já existe.
   */
  public async addAccount(): Promise<AccountSummary | null> {
    this.loggingIn.set(true);
    try {
      const account = await firstValueFrom(this.api.add());
      this.refresh();
      this.sync?.bump();
      return account;
    } catch (error) {
      if (IpcError.from(error).code === 'login_cancelled') return null;
      throw error;
    } finally {
      this.loggingIn.set(false);
    }
  }

  public async cancelLogin(): Promise<void> {
    await firstValueFrom(this.api.cancelLogin());
  }

  public async removeAccount(accountId: string): Promise<void> {
    await firstValueFrom(this.api.remove(accountId));
    this.refresh();
    this.sync?.bump();
  }
}
