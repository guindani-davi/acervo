import type { Routes } from '@angular/router';

export const routes: Routes = [
  {
    path: '',
    loadComponent: () => import('./layout/shell/shell').then((m) => m.Shell),
    children: [
      { path: '', pathMatch: 'full', redirectTo: 'accounts' },
      {
        path: 'accounts',
        loadChildren: () =>
          import('./features/accounts/accounts.routes').then((m) => m.ACCOUNTS_ROUTES),
      },
      { path: 'settings', pathMatch: 'full', redirectTo: 'settings/appearance' },
      {
        path: 'settings/appearance',
        title: 'Aparência · Acervo',
        loadComponent: () =>
          import('./features/appearance/pages/appearance-settings/appearance-settings').then(
            (m) => m.AppearanceSettings,
          ),
      },
    ],
  },
  { path: '**', redirectTo: '' },
];
