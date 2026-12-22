# Acervo — plano inicial

Cliente desktop (Windows, Rust) que junta várias contas pessoais do OneDrive numa
**única pasta local**, com a mesma experiência do cliente oficial: arquivos que
aparecem no Explorer, baixados sob demanda, com opção de "manter sempre neste
dispositivo" ou "liberar espaço".

## 1. O problema

- Existem ~4 contas pessoais do OneDrive, todas com a mesma estrutura:
  `Davi/jogos`, `Davi/livros`, `Davi/filmes`, `Davi/séries`, ...
- O cliente oficial só aceita **uma** conta pessoal por usuário do Windows.
- Programas locais (ex.: RetroArch) precisam de **um caminho no disco** para
  ler/escanear os arquivos.

Objetivo: uma pasta como `C:\Users\Davi\Acervo\` onde `jogos\` é a **união** de
`Davi/jogos` de todas as contas.

## 2. Peças necessárias

### 2.1 Registro do app no Microsoft Entra (Azure)

O "ID da Azure" de que você lembra é o **Application (client) ID** de um app
registrado. É gratuito.

1. Entrar em https://entra.microsoft.com → *Identidade → Aplicativos → Registros
   de aplicativo → Novo registro*.
   - Se a conta pessoal não tiver um diretório (tenant), o portal pede para
     criar um. Um tenant gratuito resolve. Vale conferir na hora como o portal
     está, porque essa parte muda com frequência.
2. **Tipos de conta suportados:** *Somente contas pessoais da Microsoft*
   (`PersonalMicrosoftAccount`).
3. **Plataforma:** *Aplicativos móveis e da área de trabalho*, com redirect URI
   `http://localhost` (o app abre uma porta local temporária para receber o
   código de autorização).
4. Marcar **"Permitir fluxos de cliente público"** = Sim. É um app desktop,
   então **não há client secret**.
5. Permissões delegadas do Microsoft Graph: `Files.ReadWrite`, `offline_access`,
   `User.Read`. Para um primeiro protótipo só de leitura, basta `Files.Read`.

O mesmo client ID serve para as 4 contas: cada conta faz login uma vez e
consente.

### 2.2 Autenticação (OAuth 2.0)

- Endpoint: `https://login.microsoftonline.com/consumers/oauth2/v2.0/...`
- Fluxo: **Authorization Code + PKCE** com redirect em loopback. Abre o
  navegador, o usuário escolhe a conta e o app recebe o código em
  `http://localhost:<porta>`. O *device code flow* fica de alternativa.
- Guardar o **refresh token** de cada conta no **Gerenciador de Credenciais do
  Windows** (crate `keyring`), nunca em arquivo de texto.
- Renovar o access token (~1 h) automaticamente. O refresh token tem validade
  deslizante. Se expirar, a conta fica marcada como "precisa reautenticar".

### 2.3 Microsoft Graph (API do OneDrive)

| Necessidade | Endpoint |
|---|---|
| Info/espaço da conta | `GET /me/drive` (`quota`) |
| Listar e acompanhar mudanças | `GET /me/drive/root/delta` (guarda o `deltaLink` e repete periodicamente) |
| Baixar (com *Range*) | `GET /me/drive/items/{id}/content`, que redireciona para uma URL pré-autenticada e aceita `Range` |
| Upload pequeno | `PUT /me/drive/items/{parent}:/{nome}:/content` |
| Upload grande | `createUploadSession` + blocos em múltiplos de 320 KiB |
| Renomear/mover/apagar | `PATCH` / `DELETE /me/drive/items/{id}` |

Pontos de atenção:
- **Throttling:** respeitar `429` / `503` e o cabeçalho `Retry-After`.
- **Delta** é a base de tudo: a primeira chamada lista a árvore inteira e as
  seguintes retornam só o que mudou. Basta consultar a cada 1–5 min (webhooks
  exigiriam um servidor público, o que não faz sentido aqui).
- Os metadados trazem `size`, `lastModifiedDateTime`, `eTag`/`cTag` e às vezes
  `file.hashes` (`sha1Hash`, `crc32Hash`, `quickXorHash`). A documentação é
  contraditória sobre quais hashes existem em contas pessoais, então isso
  precisa ser verificado na prática (ver §5).

### 2.4 Integração com o Windows: Cloud Files API (cfapi)

É a mesma API que o OneDrive oficial usa para o *Files On-Demand*:

- Registra-se uma **sync root** (ex.: `C:\Users\Davi\Acervo`). Ela aparece no
  painel do Explorer com ícone próprio.
- Cria-se um **placeholder** para cada arquivo: o arquivo aparece com nome,
  tamanho e data, mas ocupa 0 bytes.
- Quando algum programa **lê** o arquivo, o Windows chama o nosso callback
  `FETCH_DATA` e nós baixamos o trecho pedido do Graph. Isso é a "hidratação".
- O Explorer ganha de graça "Sempre manter neste dispositivo" / "Liberar
  espaço", os ícones de nuvem e de check e a barra de progresso.
- Em Rust: crate [`cloud-filter`](https://docs.rs/cloud-filter), wrapper de
  alto nível sobre a cfapi, com placeholders, pin e hidratação parcial. Se faltar
  algo, dá para descer para o crate `windows` (bindings oficiais).

**Alternativa descartada por ora:** um sistema de arquivos virtual via WinFsp,
que é o que o `rclone mount` faz. É mais simples, mas não tem integração com o
Explorer, não tem estados por arquivo e tudo passa por um driver de terceiros. A
cfapi é nativa e entrega exatamente a experiência que você descreveu.

## 3. O modelo de união

Cada arquivo local é mapeado para `(conta, itemId)`. A árvore local é a união
das árvores remotas, a partir de uma pasta-base configurável (`Davi/`).

```
Conta A: Davi/jogos/snes/a.sfc          ┐
Conta B: Davi/jogos/snes/b.sfc          ├─►  Acervo\jogos\snes\{a,b,c}.sfc
Conta C: Davi/jogos/snes/c.sfc          ┘    Acervo\jogos\gba\x.gba
Conta B: Davi/jogos/gba/x.gba
```

Regras a decidir:

1. **Pastas com o mesmo caminho** em contas diferentes são mescladas.
2. **Arquivo com o mesmo caminho em duas contas:**
   - mesmo tamanho e mesmo hash → mostrar só um (duplicata);
   - diferentes → mostrar os dois, com sufixo (`a (conta B).sfc`), ou
     prioridade por conta. Proposta: sufixo + aviso no log.
3. **Arquivo novo criado localmente:** em que conta ele vai?
   - Proposta: na conta que já "possui" a pasta-pai. Se a pasta existir em
     várias contas, vai para a que tem **mais espaço livre**. Deve ser
     configurável.
4. **Mover entre pastas** cujo dono é outra conta = download + upload + delete.
   Isso fica para depois.

O índice (árvore unificada, mapeamento, `deltaLink` por conta, estado de cada
arquivo) fica num **SQLite** local (`rusqlite`).

## 4. Arquitetura proposta (workspace Cargo)

```
acervo/
├─ crates/
│  ├─ graph/     # cliente HTTP do Graph: auth, delta, download (Range), upload, retry/throttling
│  ├─ index/     # SQLite: itens por conta, árvore unificada, regras de conflito/placement
│  ├─ engine/    # orquestração: loop de delta por conta, fila de downloads/uploads, cache
│  ├─ winsync/   # (Windows only) sync root + placeholders + callbacks via cloud-filter
│  └─ app/       # binário: tray icon, config, CLI de administração
└─ docs/
```

Bibliotecas candidatas: `tokio`, `reqwest` (rustls), `oauth2`, `keyring`,
`rusqlite`, `serde`/`toml`, `tracing`, `cloud-filter`, `windows`, `tray-icon`.

Interface: começar com **CLI + ícone na bandeja** (`acervo login`,
`acervo status`, `acervo pin jogos/snes`). Uma janela de configurações
(egui ou Tauri) só se fizer falta. Assim o app fica leve.

## 5. RetroArch: o ponto mais importante

O **"Escanear diretório"** do RetroArch calcula o **CRC** de cada arquivo (ou
lê o serial de CDs) para comparar com o banco de dados. Numa pasta de
placeholders, isso **força o download de todos os jogos**, exatamente como
aconteceria com o OneDrive oficial.

Opções, que podem ser combinadas:

- **A. "Sempre manter neste dispositivo"** em `jogos\`: tudo fica local. É
  simples, mas ocupa disco.
- **B. "Escaneamento manual"** do RetroArch: ele casa pelo nome do arquivo e
  **não lê o conteúdo**, então funciona com tudo na nuvem. O jogo só é baixado
  quando você abre.
- **C. (Ideia extra)** O Acervo **gera as playlists `.lpl`** diretamente,
  usando o `crc32Hash` que o Graph já fornece, se estiver disponível em contas
  pessoais, cruzado com os DATs da libretro. Isso daria um "scan por CRC" sem
  baixar nada. Precisa de verificação na fase 1.

Nos três casos, **abrir** um jogo funciona: o RetroArch lê o arquivo e o
Windows hidrata sob demanda.

## 6. Fases

| Fase | Entrega | Testável onde |
|---|---|---|
| **0. Spike de auth** | registro no Entra; `acervo login` para as 4 contas; listar `Davi/` de cada uma | Linux/Windows |
| **1. Índice** | delta de todas as contas para o SQLite; árvore unificada; `acervo ls jogos/snes`; relatório de conflitos; verificar quais hashes vêm | Linux/Windows |
| **2. Montagem só leitura (MVP)** | sync root + placeholders + hidratação sob demanda. **Aqui o RetroArch já funciona.** | Windows |
| **3. Cache e pin** | pin/unpin, liberar espaço, limite de cache, status no Explorer, delta aplicado nos placeholders (arquivos novos/removidos na nuvem) | Windows |
| **4. Escrita** | criar/renomear/apagar local → nuvem, política de destino, conflitos | Windows |
| **5. Acabamento** | tray, iniciar com o Windows, logs, (opcional) gerador de playlists RetroArch | Windows |

Observação: as fases 0–1 (Graph + índice) são código portável. A cfapi só
existe no Windows, então as fases 2+ precisam ser testadas na sua máquina. Daqui
dá para compilar para `x86_64-pc-windows-*` e verificar que compila.

## 7. Perguntas em aberto

1. **Precisa escrever** pelas pastas unificadas logo no início, ou só leitura
   (consumir jogos/livros/filmes) já resolve no começo?
2. Um mesmo arquivo pode existir em **mais de uma conta** (backup duplicado)?
   Ou as contas são complementares?
3. Para o RetroArch: tem disco para manter `jogos\` inteiro local (opção A), ou
   prefere tudo na nuvem com escaneamento manual / playlists geradas (B/C)?
4. Ordem de grandeza: quantos arquivos e quantos GB por conta?
5. Só Windows mesmo, ou há interesse futuro em Linux/Steam Deck? Lá o
   equivalente seria FUSE.
6. Ponto de montagem e nome: `C:\Users\<você>\Acervo`?
