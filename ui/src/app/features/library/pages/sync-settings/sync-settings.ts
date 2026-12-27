import { Component, computed, inject, signal } from '@angular/core';
import { rxResource } from '@angular/core/rxjs-interop';
import type { Settings } from '../../../../core/ipc/bindings/Settings';
import { IpcError } from '../../../../core/ipc/ipc-error';
import { BytesPipe } from '../../../../core/formatting/bytes.pipe';
import { SettingsTabs } from '../../../../ui/settings-tabs';
import { ILibraryApi } from '../../data/i.library.api';

/** Opções do intervalo, em minutos. */
const INTERVALS = [1, 5, 15, 30, 60] as const;

/**
 * Configurações › Sincronização: de quanto em quanto tempo o índice busca mudanças, quanto
 * espaço o cache pode ocupar no computador e o que acontece com o que é gravado na pasta.
 */
@Component({
  selector: 'app-sync-settings',
  imports: [SettingsTabs, BytesPipe],
  template: `
    <h1 class="text-2xl font-medium">Configurações</h1>
    <app-settings-tabs class="mt-4 block" />

    <section class="mt-8 max-w-prose" aria-labelledby="startup-title">
      <h2 id="startup-title" class="text-base font-medium">Ao entrar no Windows</h2>
      @if (settings(); as current) {
        <label class="mt-3 flex items-center gap-3">
          <input
            type="checkbox"
            class="toggle toggle-sm"
            [checked]="current.startWithWindows"
            [disabled]="saving()"
            (change)="save({ startWithWindows: $any($event.target).checked })"
          />
          <span class="text-sm">Abrir o Acervo na bandeja</span>
        </label>
        <p class="text-secondary-ink mt-1 text-sm">
          Sem o Acervo aberto, os arquivos que estão só na nuvem não abrem.
        </p>
      } @else if (!error()) {
        <div class="skeleton mt-3 h-6 w-56"></div>
      }
    </section>

    <section class="mt-10 max-w-prose" aria-labelledby="interval-title">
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

    <section class="mt-10 max-w-prose" aria-labelledby="write-title">
      <h2 id="write-title" class="text-base font-medium">Gravação</h2>
      <p class="text-secondary-ink mt-1 text-sm">
        O que é criado ou alterado na pasta do Acervo sobe para a nuvem. Um arquivo novo vai para a
        conta que já tem a pasta dele; entre essas, a de mais espaço livre. Cada conta guarda 1 GB
        de folga.
      </p>

      @if (accounts(); as accounts) {
        <ul class="mt-4 flex flex-col gap-1 text-sm">
          @for (account of accounts; track account.id) {
            <li class="flex justify-between gap-4">
              <span class="truncate" [title]="account.email">{{ account.email }}</span>
              <span class="figure text-secondary-ink shrink-0">
                @if (account.quota; as quota) {
                  {{ quota.remaining | bytes }} livres
                } @else {
                  espaço indisponível
                }
              </span>
            </li>
          }
        </ul>
      } @else if (accountsLoading()) {
        <div class="skeleton mt-4 h-16"></div>
      }

      @if (settings(); as current) {
        <label class="mt-6 block" for="ignore-patterns">
          <span class="text-sm">Ficam só no computador</span>
          <span class="text-secondary-ink mt-1 block text-sm">
            Um padrão por linha, com * e ?. Vale para o nome do arquivo ou de qualquer pasta acima
            dele.
          </span>
        </label>
        <textarea
          id="ignore-patterns"
          class="textarea figure mt-2 h-40 w-full"
          spellcheck="false"
          [value]="current.ignore.join('\\n')"
          [disabled]="saving()"
          (input)="ignoreDraft.set($any($event.target).value)"
        ></textarea>
        <div class="mt-2 flex justify-end">
          <button
            type="button"
            class="btn btn-sm"
            [disabled]="saving() || !ignoreChanged()"
            (click)="saveIgnore()"
          >
            Salvar lista
          </button>
        </div>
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

  private readonly accountsResource = rxResource({ stream: () => this.api.accounts() });
  protected readonly accounts = computed(() => this.accountsResource.value() ?? null);
  protected readonly accountsLoading = this.accountsResource.isLoading;

  /** Texto da lista de ignorados enquanto é editado (`null` = sem edição). */
  protected readonly ignoreDraft = signal<string | null>(null);
  protected readonly ignoreChanged = computed(() => {
    const draft = this.ignoreDraft();
    const current = this.settings();
    return draft !== null && !!current && patterns(draft).join('\n') !== current.ignore.join('\n');
  });

  protected saveIgnore(): void {
    const draft = this.ignoreDraft();
    if (draft === null) return;
    this.save({ ignore: patterns(draft) }, () => this.ignoreDraft.set(null));
  }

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

  protected save(change: Partial<Settings>, done?: () => void): void {
    const current = this.settings();
    if (!current) return;
    this.saving.set(true);
    this.saveError.set(null);
    this.api.saveSettings({ ...current, ...change }).subscribe({
      next: (settings) => {
        this.settingsResource.set(settings);
        this.saving.set(false);
        done?.();
      },
      error: (error: unknown) => {
        this.saveError.set(IpcError.from(error));
        this.saving.set(false);
      },
    });
  }
}

/** Linhas do texto, sem espaços nas pontas e sem linhas vazias. */
function patterns(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
}
