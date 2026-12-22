import type { Routes } from '@angular/router';
import { isTauri } from '@tauri-apps/api/core';
import { AccountsFakeApi } from '../../testing/accounts.fake-api';
import { IAccountsApi } from './data/i.accounts.api';
import { AccountsTauriApi } from './data/implementations/accounts.tauri-api';
import { AccountsStore } from './state/accounts.store';

export const ACCOUNTS_ROUTES: Routes = [
  {
    path: '',
    providers: [
      {
        provide: IAccountsApi,
        // No navegador (`ng serve`), sem o Rust, a interface roda com dados de exemplo.
        useFactory: () =>
          isTauri() ? new AccountsTauriApi() : new AccountsFakeApi(undefined, 400),
      },
      AccountsStore,
    ],
    children: [
      {
        path: '',
        title: 'Contas · Acervo',
        loadComponent: () => import('./pages/account-list/account-list').then((m) => m.AccountList),
      },
      {
        path: ':accountId',
        title: 'Pasta da conta · Acervo',
        loadComponent: () =>
          import('./pages/account-folder/account-folder').then((m) => m.AccountFolder),
      },
    ],
  },
];
