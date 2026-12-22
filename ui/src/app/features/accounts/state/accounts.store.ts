import { computed, Injectable, inject, signal } from '@angular/core';
import { rxResource } from '@angular/core/rxjs-interop';
import { firstValueFrom } from 'rxjs';
import type { AccountSummary } from '../../../core/ipc/bindings/AccountSummary';
import { errorMessageOf, IpcError } from '../../../core/ipc/ipc-error';
import { IAccountsApi } from '../data/i.accounts.api';

/** Contas conectadas e o login em andamento. */
@Injectable()
export class AccountsStore {
  private readonly api = inject(IAccountsApi);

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

  /** Espaço somado das contas que responderam. */
  public readonly totals = computed(() => {
    let used = 0;
    let total = 0;
    for (const account of this.accounts()) {
      used += account.quota?.used ?? 0;
      total += account.quota?.total ?? 0;
    }
    return { used, total, count: this.accounts().length };
  });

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
  }
}
