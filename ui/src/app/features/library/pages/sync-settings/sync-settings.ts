import { Component, computed, inject, signal } from '@angular/core';
import { rxResource } from '@angular/core/rxjs-interop';
import { IpcError } from '../../../../core/ipc/ipc-error';
import { SettingsTabs } from '../../../../ui/settings-tabs';
import { ILibraryApi } from '../../data/i.library.api';

/** Opções do intervalo, em minutos. */
const INTERVALS = [1, 5, 15, 30, 60] as const;

/** Configurações › Sincronização: de quanto em quanto tempo o índice busca mudanças. */
@Component({
  selector: 'app-sync-settings',
  imports: [SettingsTabs],
  template: `
    <h1 class="text-2xl font-medium">Configurações</h1>
    <app-settings-tabs class="mt-4 block" />

    <section class="mt-8 max-w-prose" aria-labelledby="interval-title">
      <h2 id="interval-title" class="text-base font-medium">Buscar mudanças no OneDrive</h2>
      <p class="text-secondary-ink mt-1 text-sm">
        Com o Acervo aberto ou na bandeja, o índice pergunta a cada conta o que mudou desde a última
        vez. Cada consulta traz só as mudanças, então intervalos curtos custam pouco.
      </p>

      @if (settings(); as current) {
        <div class="join mt-4" role="radiogroup" aria-label="Intervalo">
          @for (minutes of intervals; track minutes) {
            <button
              type="button"
              role="radio"
              class="btn btn-sm join-item"
              [class.btn-active]="current.syncIntervalMinutes === minutes"
              [attr.aria-checked]="current.syncIntervalMinutes === minutes"
              [disabled]="saving()"
              (click)="save(minutes)"
            >
              {{ minutes === 60 ? '1 h' : minutes + ' min' }}
            </button>
          }
        </div>
        @if (!isPreset(current.syncIntervalMinutes)) {
          <p class="text-secondary-ink mt-2 text-sm">
            Agora: a cada {{ current.syncIntervalMinutes }} min (definido no arquivo de
            configuração)
          </p>
        }
      } @else if (!error()) {
        <div class="skeleton mt-4 h-8 w-80"></div>
      }

      @if (error(); as error) {
        <div class="alert alert-soft alert-error mt-4" role="alert">{{ error.message }}</div>
      }
    </section>
  `,
})
export class SyncSettings {
  private readonly api = inject(ILibraryApi);

  protected readonly intervals = INTERVALS;
  protected readonly saving = signal(false);
  private readonly saveError = signal<IpcError | null>(null);

  private readonly settingsResource = rxResource({ stream: () => this.api.settings() });
  protected readonly settings = computed(() => this.settingsResource.value() ?? null);
  protected readonly error = computed(() => {
    const error = this.settingsResource.error();
    return this.saveError() ?? (error ? IpcError.from(error) : null);
  });

  protected isPreset(minutes: number): boolean {
    return (INTERVALS as readonly number[]).includes(minutes);
  }

  protected save(minutes: number): void {
    this.saving.set(true);
    this.saveError.set(null);
    this.api.saveSettings({ syncIntervalMinutes: minutes }).subscribe({
      next: (settings) => {
        this.settingsResource.set(settings);
        this.saving.set(false);
      },
      error: (error: unknown) => {
        this.saveError.set(IpcError.from(error));
        this.saving.set(false);
      },
    });
  }
}
