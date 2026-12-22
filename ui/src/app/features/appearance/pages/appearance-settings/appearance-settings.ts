import { NgTemplateOutlet } from '@angular/common';
import { Component, computed, inject } from '@angular/core';
import { type Appearance, ThemeMode } from '../../../../core/appearance/appearance';
import { DAISY_THEMES, type DaisyTheme } from '../../../../core/appearance/daisy-themes';
import { LucideCheck } from '@lucide/angular';
import { ThemeService } from '../../../../core/appearance/theme.service';
import { SettingsTabs } from '../../../../ui/settings-tabs';

type Slot = 'lightTheme' | 'darkTheme' | 'fixedTheme';

/** Configurações › Aparência: o tema do DaisyUI, guardado neste computador. */
@Component({
  selector: 'app-appearance-settings',
  imports: [NgTemplateOutlet, LucideCheck, SettingsTabs],
  template: `
    <h1 class="text-2xl font-medium">Configurações</h1>
    <app-settings-tabs class="mt-4 block" />
    <p class="text-secondary-ink mt-8 max-w-prose text-sm">
      No automático, o Acervo troca entre o tema claro e o escuro junto com o Windows.
    </p>

    <div class="join mt-6" role="radiogroup" aria-label="Modo">
      <button
        type="button"
        role="radio"
        class="btn btn-sm join-item"
        [class.btn-active]="isAuto()"
        [attr.aria-checked]="isAuto()"
        (click)="setMode(Mode.AUTO)"
      >
        Automático
      </button>
      <button
        type="button"
        role="radio"
        class="btn btn-sm join-item"
        [class.btn-active]="!isAuto()"
        [attr.aria-checked]="!isAuto()"
        (click)="setMode(Mode.FIXED)"
      >
        Fixo
      </button>
    </div>

    @if (isAuto()) {
      <section class="mt-8" aria-labelledby="light-title">
        <h2 id="light-title" class="text-base font-medium">Com o sistema claro</h2>
        <ng-container
          *ngTemplateOutlet="grid; context: { themes: lightThemes, slot: 'lightTheme' }"
        />
      </section>
      <section class="mt-8" aria-labelledby="dark-title">
        <h2 id="dark-title" class="text-base font-medium">Com o sistema escuro</h2>
        <ng-container
          *ngTemplateOutlet="grid; context: { themes: darkThemes, slot: 'darkTheme' }"
        />
      </section>
    } @else {
      <section class="mt-8" aria-labelledby="fixed-title">
        <h2 id="fixed-title" class="text-base font-medium">Tema</h2>
        <ng-container
          *ngTemplateOutlet="grid; context: { themes: allThemes, slot: 'fixedTheme' }"
        />
      </section>
    }

    <ng-template #grid let-themes="themes" let-slot="slot">
      <div class="mt-3 grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-5">
        @for (theme of themes; track theme.name) {
          <button
            type="button"
            class="rounded-box cursor-pointer overflow-hidden border text-left transition-colors"
            [class.border-base-300]="!isChosen(slot, theme.name)"
            [class.border-primary]="isChosen(slot, theme.name)"
            [class.outline-2]="isChosen(slot, theme.name)"
            [class.outline-primary]="isChosen(slot, theme.name)"
            [attr.aria-pressed]="isChosen(slot, theme.name)"
            [attr.aria-label]="'Tema ' + theme.name"
            (click)="choose(slot, theme.name)"
          >
            <div class="bg-base-100 text-base-content" [attr.data-theme]="theme.name">
              <div class="flex items-center justify-between gap-2 px-3 pt-3">
                <span class="truncate text-sm font-medium">{{ theme.name }}</span>
                @if (isChosen(slot, theme.name)) {
                  <svg lucideCheck class="text-primary shrink-0"></svg>
                }
              </div>
              <div class="flex gap-1 px-3 pt-2 pb-3" aria-hidden="true">
                <span class="bg-primary rounded-field h-5 w-full"></span>
                <span class="bg-secondary rounded-field h-5 w-full"></span>
                <span class="bg-accent rounded-field h-5 w-full"></span>
                <span class="bg-neutral rounded-field h-5 w-full"></span>
              </div>
            </div>
          </button>
        }
      </div>
    </ng-template>
  `,
})
export class AppearanceSettings {
  private readonly theme = inject(ThemeService);
  protected readonly Mode = ThemeMode;
  protected readonly allThemes: readonly DaisyTheme[] = DAISY_THEMES;
  protected readonly lightThemes = DAISY_THEMES.filter((theme) => theme.colorScheme === 'light');
  protected readonly darkThemes = DAISY_THEMES.filter((theme) => theme.colorScheme === 'dark');
  protected readonly isAuto = computed(() => this.theme.appearance().mode === ThemeMode.AUTO);

  protected isChosen(slot: Slot, name: string): boolean {
    return this.theme.appearance()[slot] === name;
  }

  protected setMode(mode: ThemeMode): void {
    if (this.theme.appearance().mode === mode) return;
    this.save({ ...this.theme.appearance(), mode });
  }

  protected choose(slot: Slot, name: string): void {
    if (this.isChosen(slot, name)) return;
    this.save({ ...this.theme.appearance(), [slot]: name });
  }

  private save(next: Appearance): void {
    this.theme.save(next);
  }
}
