import type { CommandError } from './bindings/CommandError';

/** Erro de um command do Rust: `code` para decidir o que mostrar, `message` para a pessoa. */
export class IpcError extends Error {
  public constructor(
    public readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = 'IpcError';
  }

  /** O `invoke` rejeita com o `CommandError` serializado, ou com texto em falhas do próprio IPC. */
  public static from(error: unknown): IpcError {
    if (error instanceof IpcError) return error;
    if (isCommandError(error)) return new IpcError(error.code, capitalize(error.message));
    const message = error instanceof Error ? error.message : String(error);
    return new IpcError('ipc', capitalize(message));
  }
}

/** Mensagem pronta para a tela, para qualquer erro. */
export function errorMessageOf(error: unknown): string {
  return IpcError.from(error).message;
}

function isCommandError(value: unknown): value is CommandError {
  return (
    typeof value === 'object' &&
    value !== null &&
    typeof (value as CommandError).code === 'string' &&
    typeof (value as CommandError).message === 'string'
  );
}

/** As mensagens do Rust começam em minúscula (servem também para logs). */
function capitalize(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}
