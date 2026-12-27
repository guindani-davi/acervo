/**
 * Cor de cada conta, pela ordem da lista: a mesma nos marcadores (Explorar, Colisões, Início),
 * na barra do acervo e na barra de cada card. Papéis do tema que não carregam aviso, para a cor
 * dizer só "qual conta".
 */
export const ACCOUNT_SWATCHES = ['bg-primary', 'bg-secondary', 'bg-accent', 'bg-info'] as const;

export function swatchFor(index: number): string {
  return ACCOUNT_SWATCHES[index % ACCOUNT_SWATCHES.length] ?? ACCOUNT_SWATCHES[0];
}
