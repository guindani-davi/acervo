import { DatePipe } from '@angular/common';
import { Component, computed, effect, inject, input } from '@angular/core';
import { RouterLink } from '@angular/router';
import { LucideArrowLeft, LucideFile, LucideFolder } from '@lucide/angular';
import { BytesPipe } from '../../../../core/formatting/bytes.pipe';
import { AccountsStore } from '../../state/accounts.store';
import { FolderStore } from '../../state/folder.store';

interface Crumb {
  readonly label: string;
  readonly path: string;
}

/** A pasta-base de uma conta e as subpastas, direto do OneDrive. */
@Component({
  selector: 'app-account-folder',
  imports: [DatePipe, RouterLink, BytesPipe, LucideArrowLeft, LucideFile, LucideFolder],
  providers: [FolderStore],
  templateUrl: './account-folder.html',
})
export class AccountFolder {
  private readonly accounts = inject(AccountsStore);
  protected readonly folder = inject(FolderStore);

  /** Parâmetro da rota. */
  public readonly accountId = input.required<string>();
  /** `?path=jogos/snes`, relativo à pasta-base. */
  public readonly path = input<string | undefined>();

  protected readonly currentPath = computed(() => this.path() ?? '');
  protected readonly account = computed(() => this.accounts.find(this.accountId()));
  protected readonly baseFolder = computed(() => this.account()?.baseFolder ?? 'Acervo');

  protected readonly crumbs = computed<Crumb[]>(() => {
    const segments = this.currentPath().split('/').filter(Boolean);
    return segments.map((label, index) => ({
      label,
      path: segments.slice(0, index + 1).join('/'),
    }));
  });

  public constructor() {
    if (!this.accounts.hasLoaded()) this.accounts.refresh();
    effect(() => this.folder.open(this.accountId(), this.currentPath()));
  }

  protected childPath(name: string): string {
    return this.currentPath() ? `${this.currentPath()}/${name}` : name;
  }
}
