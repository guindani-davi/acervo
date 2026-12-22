import { Component, inject, signal } from '@angular/core';
import { Router } from '@angular/router';
import { LucidePlus } from '@lucide/angular';
import type { AccountSummary } from '../../../../core/ipc/bindings/AccountSummary';
import { errorMessageOf } from '../../../../core/ipc/ipc-error';
import { ConfirmService } from '../../../../ui/confirm-dialog/confirm.service';
import { AccountCard } from '../../components/account-card/account-card';
import { swatchFor } from '../../components/account-swatch';
import { CollectionBar } from '../../components/collection-bar/collection-bar';
import { AccountsStore } from '../../state/accounts.store';

/** Contas: as contas do OneDrive que formam o acervo. */
@Component({
  selector: 'app-account-list',
  imports: [AccountCard, CollectionBar, LucidePlus],
  templateUrl: './account-list.html',
})
export class AccountList {
  protected readonly store = inject(AccountsStore);
  private readonly confirm = inject(ConfirmService);
  private readonly router = inject(Router);

  protected readonly actionError = signal<string | null>(null);
  protected readonly notice = signal<string | null>(null);
  protected readonly swatchFor = swatchFor;

  public constructor() {
    // O store vive enquanto a feature estiver carregada: ao voltar para a tela, consulta de novo.
    if (this.store.hasLoaded()) this.store.refresh();
  }

  protected async addAccount(): Promise<void> {
    this.clearMessages();
    try {
      const account = await this.store.addAccount();
      if (account) this.notice.set(`${account.email} conectada`);
    } catch (error) {
      this.actionError.set(errorMessageOf(error));
    }
  }

  protected async cancelLogin(): Promise<void> {
    try {
      await this.store.cancelLogin();
    } catch (error) {
      this.actionError.set(errorMessageOf(error));
    }
  }

  protected browse(account: AccountSummary): void {
    void this.router.navigate(['/accounts', account.id]);
  }

  protected async disconnect(account: AccountSummary): Promise<void> {
    this.clearMessages();
    const confirmed = await this.confirm.ask(
      `Desconectar ${account.email}? Os arquivos no OneDrive continuam lá; só o Acervo deixa de acessar a conta.`,
      'Desconectar',
    );
    if (!confirmed) return;
    try {
      await this.store.removeAccount(account.id);
      this.notice.set(`${account.email} desconectada`);
    } catch (error) {
      this.actionError.set(errorMessageOf(error));
    }
  }

  private clearMessages(): void {
    this.actionError.set(null);
    this.notice.set(null);
  }
}
