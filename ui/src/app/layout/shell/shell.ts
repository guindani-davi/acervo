import { Component, signal } from '@angular/core';
import { RouterLink, RouterLinkActive, RouterOutlet } from '@angular/router';
import { isTauri } from '@tauri-apps/api/core';
import { LucideCloud, LucideMenu, LucideSettings } from '@lucide/angular';

/**
 * Casca do app: barra lateral fixa em janelas largas; em janelas estreitas, cabeçalho com botão
 * que abre a lateral.
 */
@Component({
  selector: 'app-shell',
  imports: [RouterOutlet, RouterLink, RouterLinkActive, LucideCloud, LucideMenu, LucideSettings],
  template: `
    <div class="drawer lg:drawer-open">
      <input
        id="shell-drawer"
        type="checkbox"
        class="drawer-toggle"
        aria-label="Abrir o menu"
        [checked]="menuOpen()"
        (change)="menuOpen.set($any($event.target).checked)"
      />

      <div class="drawer-content flex min-h-dvh flex-col">
        <header
          class="sticky top-0 z-10 flex h-14 items-center gap-2 border-b border-base-300 bg-base-100 px-2 lg:hidden"
        >
          <label
            for="shell-drawer"
            class="btn btn-ghost btn-sm btn-square"
            aria-label="Abrir o menu"
          >
            <svg lucideMenu></svg>
          </label>
          <span class="text-base font-medium">Acervo</span>
        </header>

        @if (demo) {
          <p class="border-b border-warning/40 bg-warning/15 px-4 py-2 text-sm lg:px-8">
            Fora do app: a interface está com dados de exemplo
          </p>
        }

        <main class="mx-auto w-full max-w-[1200px] flex-1 px-4 pt-6 pb-12 lg:px-8 lg:pt-8">
          <router-outlet />
        </main>
      </div>

      <div class="drawer-side z-20">
        <label for="shell-drawer" aria-label="Fechar o menu" class="drawer-overlay"></label>
        <aside class="flex min-h-full w-60 flex-col border-r border-base-300 bg-base-100">
          <a class="flex h-14 items-center px-6 text-base font-medium" routerLink="/">Acervo</a>
          <ul class="menu w-full gap-1 px-3" aria-label="Principal">
            <li>
              <a
                routerLink="/accounts"
                routerLinkActive="menu-active"
                ariaCurrentWhenActive="page"
                (click)="menuOpen.set(false)"
              >
                <svg lucideCloud></svg>
                Contas
              </a>
            </li>
          </ul>
          <ul class="menu mt-auto w-full gap-1 border-t border-base-300 px-3 py-3">
            <li>
              <a
                routerLink="/settings"
                routerLinkActive="menu-active"
                ariaCurrentWhenActive="page"
                (click)="menuOpen.set(false)"
              >
                <svg lucideSettings></svg>
                Configurações
              </a>
            </li>
          </ul>
        </aside>
      </div>
    </div>
  `,
})
export class Shell {
  protected readonly menuOpen = signal(false);
  /** No navegador (`ng serve`), sem o Rust por trás, as APIs usam dados de exemplo. */
  protected readonly demo = !isTauri();
}
