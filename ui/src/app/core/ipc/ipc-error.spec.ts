import { errorMessageOf, IpcError } from './ipc-error';

describe('IpcError', () => {
  it('lê o CommandError do Rust', () => {
    const error = IpcError.from({
      code: 'needs_login',
      message: 'esta conta precisa entrar de novo',
    });
    expect(error.code).toBe('needs_login');
    expect(error.message).toBe('Esta conta precisa entrar de novo');
  });

  it('aceita falhas do próprio IPC', () => {
    expect(IpcError.from('command not found').code).toBe('ipc');
    expect(errorMessageOf(new Error('falhou'))).toBe('Falhou');
  });
});
