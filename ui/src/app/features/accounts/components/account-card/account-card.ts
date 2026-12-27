import { Component, computed, input, output } from '@angular/core';
import { LucideFolderOpen, LucideLogIn, LucideLogOut } from '@lucide/angular';
import { BytesPipe } from '../../../../core/formatting/bytes.pipe';
import type { AccountSummary } from '../../../../core/ipc/bindings/AccountSummary';

/** Uma conta: e-mail, situação, espaço usado e ações. */
@Component({
  selector: 'app-account-card',
  imports: [BytesPipe, LucideFolderOpen, LucideLogIn, LucideLogOut],
  template: `
    <article class="card border border-base-300 bg-base-100">
      <div class="card-body gap-4">
        <header class="flex items-start justify-between gap-3">
          <div class="min-w-0">
            <h2 class="flex items-center gap-2 text-base font-medium" [title]="account().email">
              <span
                class="size-2.5 shrink-0 rounded-sm"
                [class]="swatch()"
                aria-hidden="true"
              ></span>
              <span class="truncate">{{ account().email }}</span>
            </h2>
            <p class="text-muted truncate text-sm">
              {{ account().displayName ?? 'Conta pessoal' }} · pasta
              <span class="figure">{{ account().baseFolder }}</span>
            </p>
          </div>
          @switch (account().status.kind) {
            @case ('needsLogin') {
              <span class="badge badge-warning badge-soft shrink-0">Acesso expirado</span>
            }
            @case ('unavailable') {
              <span class="badge badge-error badge-soft shrink-0">Indisponível</span>
            }
          }
        </header>

        @if (account().quota; as quota) {
          <div>
            <div
              class="bg-base-content/10 h-2 w-full overflow-hidden rounded-full"
              role="progressbar"
              [attr.aria-valuenow]="quota.used"
              aria-valuemin="0"
              [attr.aria-valuemax]="quota.total"
              [attr.aria-label]="'Espaço usado em ' + account().email"
            >
              <div
                class="h-full rounded-full"
                [class]="usage() >= 0.95 ? 'bg-warning' : swatch()"
                [style.width.%]="usage() * 100"
              ></div>
            </div>
            <p class="mt-1 flex justify-between text-sm">
              <span class="tabular-nums"
                >{{ quota.used | bytes }} de {{ quota.total | bytes }}</span
              >
              <span class="text-muted tabular-nums">{{ quota.remaining | bytes }} livres</span>
            </p>
          </div>
        } @else if (status(); as text) {
          <p class="text-secondary-ink text-sm">{{ text }}</p>
        }

        <footer class="card-actions items-center justify-between">
          <div class="flex gap-2">
            @if (account().status.kind === 'needsLogin') {
              <button type="button" class="btn btn-primary btn-sm" (click)="reconnect.emit()">
                <svg lucideLogIn></svg>
                Entrar de novo
              </button>
            } @else {
              <button type="button" class="btn btn-sm" (click)="browse.emit()">
                <svg lucideFolderOpen></svg>
                Ver pasta
              </button>
            }
          </div>
          <button
            type="button"
            class="btn btn-ghost btn-sm text-secondary-ink transition-colors hover:text-error"
            (click)="disconnect.emit()"
          >
            <svg lucideLogOut></svg>
            Desconectar
          </button>
        </footer>
      </div>
    </article>
  `,
})
export class AccountCard {
  public readonly account = input.required<AccountSummary>();
  /** Classe de cor da conta, a mesma da barra do acervo. */
  public readonly swatch = input('bg-primary');
  public readonly browse = output();
  public readonly reconnect = output();
  public readonly disconnect = output();

  protected readonly usage = computed(() => {
    const quota = this.account().quota;
    return quota && quota.total > 0 ? quota.used / quota.total : 0;
  });

  protected readonly status = computed(() => {
    const status = this.account().status;
    switch (status.kind) {
      case 'needsLogin':
        return 'O acesso expirou ou foi revogado. Entre de novo para continuar usando esta conta.';
      case 'unavailable':
        return status.message;
      default:
        return null;
    }
  });
}
