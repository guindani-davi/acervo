import { Component, computed, inject, signal } from '@angular/core';
import { rxResource } from '@angular/core/rxjs-interop';
import type { Settings } from '../../../../core/ipc/bindings/Settings';
import { IpcError } from '../../../../core/ipc/ipc-error';
import { SettingsTabs } from '../../../../ui/settings-tabs';
import { ILibraryApi } from '../../data/i.library.api';

/** Opções do intervalo, em minutos. */
const INTERVALS = [1, 5, 15, 30, 60] as const;

/**
 * Configurações › Sincronização: de quanto em quanto tempo o índice busca mudanças e quanto
 * espaço o cache pode ocupar no computador.
 */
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
              (click)="save({ syncIntervalMinutes: minutes })"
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
    </section>

    <section class="mt-10 max-w-prose" aria-labelledby="cache-title">
      <h2 id="cache-title" class="text-base font-medium">Espaço no computador</h2>
      <p class="text-secondary-ink mt-1 text-sm">
        Arquivos abertos ficam no computador para abrir rápido da próxima vez. Quando passam do
        limite, os usados há mais tempo voltam a ficar só na nuvem. Arquivos fixados não contam.
      </p>

      @if (settings(); as current) {
        <label class="mt-4 flex items-center gap-3">
          <span class="text-sm">Limite</span>
          <span class="input input-sm w-36">
            <input
              type="number"
              min="1"
              step="1"
              inputmode="numeric"
              aria-label="Limite do cache em GB"
              [value]="current.cacheLimitGb"
              [disabled]="saving()"
              (change)="saveLimit($any($event.target))"
            />
            <span class="text-secondary-ink">GB</span>
          </span>
        </label>
      } @else if (!error()) {
        <div class="skeleton mt-4 h-8 w-48"></div>
      }
    </section>

    @if (error(); as error) {
      <div class="alert alert-soft alert-error mt-6 max-w-prose" role="alert">
        {{ error.message }}
      </div>
    }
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

  /** Valor digitado no limite: inteiro de 1 GB para cima; inválido volta ao atual. */
  protected saveLimit(input: HTMLInputElement): void {
    const current = this.settings();
    const value = Math.round(Number(input.value));
    if (!current || !Number.isFinite(value) || value < 1) {
      input.value = String(current?.cacheLimitGb ?? '');
      return;
    }
    if (value !== current.cacheLimitGb) this.save({ cacheLimitGb: value });
  }

  protected save(change: Partial<Settings>): void {
    const current = this.settings();
    if (!current) return;
    this.saving.set(true);
    this.saveError.set(null);
    this.api.saveSettings({ ...current, ...change }).subscribe({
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
