import { DatePipe } from '@angular/common';
import { Component, computed, effect, inject, input, signal } from '@angular/core';
import { Router, RouterLink } from '@angular/router';
import { LucideFile, LucideFolder, LucideSearch, LucideX } from '@lucide/angular';
import { BytesPipe } from '../../../../core/formatting/bytes.pipe';
import { AccountMarks } from '../../components/account-marks';
import { ExploreStore } from '../../state/explore.store';
import { SyncStore } from '../../state/sync.store';

/** Espera depois da última tecla antes de buscar. */
const SEARCH_DEBOUNCE_MS = 250;

interface Crumb {
  readonly label: string;
  readonly path: string;
}

/** Explorar: a árvore unificada das contas e a busca por nome no acervo inteiro. */
@Component({
  selector: 'app-explore',
  imports: [
    DatePipe,
    RouterLink,
    BytesPipe,
    AccountMarks,
    LucideFile,
    LucideFolder,
    LucideSearch,
    LucideX,
  ],
  providers: [ExploreStore],
  templateUrl: './explore.html',
})
export class Explore {
  private readonly router = inject(Router);
  protected readonly store = inject(ExploreStore);
  protected readonly sync = inject(SyncStore);

  /** `?path=jogos/snes`, relativo ao acervo. */
  public readonly path = input<string | undefined>();
  /** `?q=pokemon`: a busca em andamento. */
  public readonly q = input<string | undefined>();

  /** O que está digitado, antes de virar busca. */
  protected readonly draft = signal('');

  protected readonly crumbs = computed<Crumb[]>(() => {
    const segments = this.store.path().split('/').filter(Boolean);
    return segments.map((label, index) => ({
      label,
      path: segments.slice(0, index + 1).join('/'),
    }));
  });

  public constructor() {
    effect(() => this.store.path.set(this.path() ?? ''));
    effect(() => {
      const query = this.q() ?? '';
      this.store.query.set(query);
      this.draft.set(query);
    });
    let timer: ReturnType<typeof setTimeout> | undefined;
    effect((onCleanup) => {
      const draft = this.draft();
      if (draft === (this.q() ?? '')) return;
      timer = setTimeout(() => this.navigate({ q: draft || null }), SEARCH_DEBOUNCE_MS);
      onCleanup(() => clearTimeout(timer));
    });
  }

  protected clearSearch(): void {
    this.draft.set('');
    this.navigate({ q: null });
  }

  /** A pasta onde um resultado da busca está. */
  protected parentOf(path: string): string {
    return path.split('/').slice(0, -1).join('/');
  }

  private navigate(queryParams: Record<string, string | null>): void {
    void this.router.navigate([], { queryParams, queryParamsHandling: 'merge', replaceUrl: true });
  }
}
