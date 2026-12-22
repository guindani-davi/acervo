# Acervo

Várias contas pessoais do OneDrive numa pasta só. Cada conta tem uma pasta `Acervo/` na raiz, e o
app junta todas elas em `%USERPROFILE%\Acervo`, com arquivos baixados sob demanda.

O plano completo está em [docs/PLANO.md](docs/PLANO.md).

## Situação

Fase 0: login das contas (OAuth com PKCE, tokens no Gerenciador de Credenciais do Windows), tela
Contas com espaço e situação de cada conta, e navegação pela pasta `Acervo/` de cada uma direto do
OneDrive. A pasta unificada no Windows começa na fase 2.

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

Usa a mesma configuração, o mesmo índice e o mesmo cofre de credenciais do app. Com o app aberto,
os dois disputam o índice; prefira um de cada vez.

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
