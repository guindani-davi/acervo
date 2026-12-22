import type { Routes } from '@angular/router';
import { provideLibrary } from './features/library/library.providers';

export const routes: Routes = [
  {
    path: '',
    loadComponent: () => import('./layout/shell/shell').then((m) => m.Shell),
    // A sincronização e o acervo valem para todas as telas e para a barra lateral.
    providers: [provideLibrary()],
    children: [
      { path: '', pathMatch: 'full', redirectTo: 'home' },
      {
        path: 'home',
        title: 'Início · Acervo',
        loadComponent: () => import('./features/library/pages/home/home').then((m) => m.Home),
      },
      {
        path: 'library',
        title: 'Explorar · Acervo',
        loadComponent: () =>
          import('./features/library/pages/explore/explore').then((m) => m.Explore),
      },
      {
        path: 'activity',
        title: 'Atividade · Acervo',
        loadComponent: () =>
          import('./features/library/pages/activity/activity').then((m) => m.Activity),
      },
      {
        path: 'collisions',
        title: 'Colisões · Acervo',
        loadComponent: () =>
          import('./features/library/pages/collisions/collisions').then((m) => m.Collisions),
      },
      {
        path: 'accounts',
        loadChildren: () =>
          import('./features/accounts/accounts.routes').then((m) => m.ACCOUNTS_ROUTES),
      },
      { path: 'settings', pathMatch: 'full', redirectTo: 'settings/sync' },
      {
        path: 'settings/sync',
        title: 'Sincronização · Acervo',
        loadComponent: () =>
          import('./features/library/pages/sync-settings/sync-settings').then(
            (m) => m.SyncSettings,
          ),
      },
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
