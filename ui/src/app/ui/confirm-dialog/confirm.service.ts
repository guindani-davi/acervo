import { Service, signal } from '@angular/core';

export interface ConfirmRequest {
  readonly message: string;
  readonly confirmLabel: string;
  readonly resolve: (confirmed: boolean) => void;
}

/** Pergunta de confirmação no tema do app (no lugar da caixa nativa do navegador). */
@Service()
export class ConfirmService {
  public readonly request = signal<ConfirmRequest | null>(null);

  public ask(message: string, confirmLabel = 'Confirmar'): Promise<boolean> {
    this.request()?.resolve(false);
    return new Promise<boolean>((resolve) => {
      this.request.set({ message, confirmLabel, resolve });
    });
  }

  public answer(confirmed: boolean): void {
    const current = this.request();
    if (!current) return;
    this.request.set(null);
    current.resolve(confirmed);
  }
}
