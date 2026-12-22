import { Component } from '@angular/core';
import { RouterLink, RouterLinkActive } from '@angular/router';

/** Abas das Configurações. */
@Component({
  selector: 'app-settings-tabs',
  imports: [RouterLink, RouterLinkActive],
  template: `
    <nav role="tablist" class="tabs tabs-border" aria-label="Configurações">
      <a
        role="tab"
        class="tab"
        routerLink="/settings/sync"
        routerLinkActive="tab-active"
        ariaCurrentWhenActive="page"
      >
        Sincronização
      </a>
      <a
        role="tab"
        class="tab"
        routerLink="/settings/appearance"
        routerLinkActive="tab-active"
        ariaCurrentWhenActive="page"
      >
        Aparência
      </a>
    </nav>
  `,
})
export class SettingsTabs {}
