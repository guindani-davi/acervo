# Acervo

Várias contas pessoais do OneDrive numa pasta só. Cada conta tem uma pasta `Acervo/` na raiz, e o
app junta todas elas em `%USERPROFILE%\Acervo`, com arquivos baixados sob demanda.

O plano completo está em [docs/PLANO.md](docs/PLANO.md). O que acontece em cada operação na pasta (criar, mover, apagar, com o
app aberto ou fechado, e o que vem da nuvem) está em [docs/OPERACOES.md](docs/OPERACOES.md).

## Situação

Fases 0 a 5 prontas (tabela na seção 7 do plano): contas, índice, pasta sob demanda no Explorer,
cache com fixar/liberar, escrita para a nuvem, instalador e iniciar com o Windows.

## Estrutura

```
crates/graph/    cliente do Microsoft Graph e login OAuth (portável)
crates/engine/   núcleo: contas, configuração, tokens (portável)
crates/cli/      acervo-cli, diagnóstico pela linha de comando
app/             app Tauri 2: commands, bandeja, janela
ui/              interface Angular 22 + Tailwind 4 + DaisyUI 5
```

Os tipos que a interface recebe do Rust são gerados pelo `ts-rs` em
`ui/src/app/core/ipc/bindings/` ao rodar `cargo test`. Não edite esses arquivos à mão.

## Rodar no Windows

Pré-requisitos: [Rust](https://rustup.rs) (stable, com o toolchain MSVC e o "Desktop development
with C++" do Visual Studio Build Tools), Node 24 e o WebView2, que já vem no Windows 10/11.

```bash
npm ci
```

```bash
npm run dev
```

O `npm run dev` sobe o `ng serve` e abre o app com recarga automática. Para gerar o instalador:

```bash
npm run build
```

O instalador fica em `target/release/bundle/nsis/`. O CI também gera o instalador a cada push e
o publica como artefato da execução (`acervo-instalador-windows`).

O instalador é por usuário (sem administrador). Na primeira instalação ele pergunta se exclui a
pasta Acervo do Windows Defender: sem isso, todo arquivo aberto é baixado inteiro (`docs/PLANO.md`
§5.4), e o Windows pede permissão de administrador só para esse passo. Desinstalar desfaz a pasta
no Explorer e tira o app da inicialização; os arquivos baixados ficam na pasta, e a configuração
e as contas ficam a menos que "apagar dados" seja marcado. Instalar de novo religa a pasta sem
reenviar nada.

O app abre com o Windows, só na bandeja (Configurações › Sincronização). Pela bandeja dá para
abrir a pasta e pausar a sincronização; a dica do ícone mostra a situação.

## Só a interface, no navegador

```bash
npm run dev:ui
```

Fora do Tauri, a interface usa dados de exemplo (`ui/src/app/testing/*.fake-api.ts`) e
mostra um aviso no topo. Serve para ajustar o visual sem o Rust.

## Testes

```bash
npm test
```

Roda `cargo test --workspace` e os testes da interface (Vitest).

## CLI de diagnóstico

```bash
cargo run -p acervo-cli -- accounts
```

Comandos:

| Comando | O que faz |
|---|---|
| `accounts` | contas conectadas, situação e espaço |
| `login` / `logout <e-mail>` | conecta ou desconecta uma conta |
| `ls <e-mail> [caminho]` | lista uma pasta de uma conta, direto do OneDrive |
| `sync` | atualiza o índice com as mudanças de todas as contas |
| `tree [caminho]` | lista uma pasta do acervo unificado, pelo índice |
| `find <texto>` | busca por nome no acervo inteiro |
| `collisions` | caminhos que existem em mais de uma conta |
| `stats` | números por conta, com quantos arquivos trouxeram cada hash |
| `mount` | conecta a pasta do Acervo no Explorer até Ctrl-C (só Windows, com o app fechado) |
| `unmount` | desfaz o registro da pasta no Windows |
| `cache` | quanto do acervo está no computador, o limite e os maiores arquivos |
| `fixar <caminho>` | "Sempre manter neste dispositivo" (o app baixa, se estiver aberto) |
| `liberar <caminho>` | "Liberar espaço" (o app libera, se estiver aberto) |
| `fila [confirmar\|restaurar]` | o que falta ir para a nuvem; com `confirmar`/`restaurar`, responde às exclusões em massa |
| `verificar` | confere o registro do que está sincronizado: operações com erro, item em mais de um caminho, caminho diferente do índice e cópias "(conflito PC)" |
| `teste-escrita` | testa a escrita no OneDrive numa pasta descartável (`Acervo/_teste-acervo`, que termina na lixeira) |

Usa a mesma configuração, o mesmo índice e o mesmo cofre de credenciais do app. Com o app aberto,
os dois disputam o índice; prefira um de cada vez.

## A pasta no Explorer (Windows)

Ao abrir, o app registra `%USERPROFILE%\Acervo` como pasta sob demanda, do mesmo jeito que o
OneDrive faz com a dele. Cada subpasta é preenchida quando é aberta, a partir do índice. Ao ler um
arquivo, o app baixa só o trecho pedido, com pelo menos 4 MB de leitura antecipada. A tela
Atividade mostra quanto cada programa baixou.

- Na primeira vez, a pasta precisa estar vazia ou não existir. Uma pasta que já foi do Acervo
  (depois de desinstalar ou de `acervo-cli unmount`) é aceita de volta.
- Outro lugar: `mount-path = 'D:\Acervo'` no `config.toml`. Na próxima abertura, o registro
  antigo é desfeito e o novo é criado.
- Para tirar a pasta do Windows, feche o app e rode `acervo-cli unmount`. O que não estava baixado
  some da pasta. O conteúdo no OneDrive não é tocado.
- O que é criado, alterado, renomeado ou apagado dentro da pasta vai para a nuvem (fase 4). Arquivo
  novo vai para a conta que já tem a pasta dele; entre essas, a de mais espaço livre. O que foi
  apagado vai para a lixeira do OneDrive. A lista de ignorados (Configurações › Sincronização,
  começando por `*.nsp`) fica só no computador.
- Depois de cada sincronização, as pastas já abertas voltam a ser consultadas: os arquivos novos do
  OneDrive aparecem ao abrir a pasta de novo, e o que foi apagado ou renomeado na nuvem sai do
  disco (arquivos criados no computador nunca são apagados).

## Log

O app grava o log em `%LOCALAPPDATA%\Acervo\data\acervo.log`, recomeçado a cada abertura. É o
primeiro lugar a olhar quando a pasta no Explorer dá erro.

## Onde ficam os dados

| O quê | Onde (Windows) |
|---|---|
| Contas conectadas e preferências | `%APPDATA%\Acervo\config\config.toml` |
| Refresh tokens | Gerenciador de Credenciais do Windows, serviço `Acervo` |
| Índice do acervo (SQLite) | `%LOCALAPPDATA%\Acervo\data\index.sqlite3`; pode ser apagado, é refeito na próxima sincronização |
| Tema da interface | armazenamento local do WebView2 |

O intervalo entre sincronizações (padrão 5 min) muda em Configurações › Sincronização ou com
`sync-interval-minutes = 10` no `config.toml`.

O client ID do registro no Microsoft Entra fica no código (`crates/graph/src/auth.rs`) e pode ser
trocado com `client-id = "..."` no `config.toml`.
