# Acervo — plano inicial

Cliente desktop (Windows, Rust) que junta várias contas pessoais do OneDrive numa
**única pasta local**, com a mesma experiência do cliente oficial: arquivos que
aparecem no Explorer, baixados sob demanda, com opção de "manter sempre neste
dispositivo" ou "liberar espaço".

## 1. O problema

- São 4 contas pessoais do OneDrive, todas com a mesma estrutura:
  `Davi/jogos`, `Davi/livros`, `Davi/filmes`, `Davi/séries`, `Davi/músicas`, ...
- As contas são **complementares**: nenhum arquivo aparece em mais de uma.
- Escala: 3 contas de 1 TB cheias e uma 4ª com ~950 GB em `Davi/`. Essa 4ª
  conta também tem outras pastas na raiz (ex.: `Josiane/`), que **não** entram no
  acervo. São ~4 TB e centenas de milhares de arquivos (ROMs até PS3+).
- **Nada cabe localmente:** tudo fica na nuvem e é baixado sob demanda.
- O cliente oficial só aceita **uma** conta pessoal por usuário do Windows.
- Consumidores do acervo:
  - **Windows:** RetroArch (jogos), Explorer, leitores de livros etc.
  - **Servidor Ubuntu (notebook):** Jellyfin (filmes/séries), um servidor de
    música, todos servindo a TV e outros aparelhos.

Objetivo: uma pasta como `C:\Users\Davi\Acervo\` que é a **união das pastas
`Davi/` de todas as contas**. Nela, `Acervo\jogos\` soma os `Davi/jogos` de
todas as contas, `Acervo\filmes\` soma os `Davi/filmes`, e assim por diante.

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

A **raiz** da pasta local é a união das pastas `Davi/` de cada conta. A
pasta-base é configurável por conta, e o que fica fora dela (ex.: `Josiane/`) é
ignorado. Cada arquivo local aponta para `(conta, itemId)`.

```
Conta A: Davi/jogos/snes/a.sfc          ┐
Conta B: Davi/jogos/snes/b.sfc          ├─►  Acervo\jogos\snes\{a,b}.sfc
Conta B: Davi/filmes/X (2001)/X.mkv     ├─►  Acervo\filmes\X (2001)\X.mkv
Conta D: Davi/jogos/gba/x.gba           ┘    Acervo\jogos\gba\x.gba
Conta D: Josiane/...                     ✗   (fora da pasta-base, ignorado)
```

Cada programa aponta para a subpasta que lhe interessa: o RetroArch para
`Acervo\jogos\<console>`, o Jellyfin para `filmes` e `séries`, e assim por
diante. Ter outras pastas ao lado não atrapalha.

Regras:

1. **Pastas com o mesmo caminho** em contas diferentes são mescladas.
2. **Arquivo com o mesmo caminho em duas contas:** como as contas são
   complementares, isso não deveria acontecer. Se acontecer, o app mostra os
   dois com sufixo (`a (conta B).sfc`) e registra um aviso.
3. **Arquivo novo criado localmente** (fase de escrita): vai para a conta que
   já tem a pasta-pai. Se mais de uma tiver, vai para a de **mais espaço
   livre**. Se nenhuma couber, o app recusa com erro claro. Como as contas
   ficarão quase cheias, isso tem que ser checado antes do upload.
4. **Mover entre contas** = download + upload + delete. Fica para depois.

Escala: com centenas de milhares de itens, os placeholders **não** são criados
todos de uma vez. A cfapi permite popular uma pasta só quando ela é aberta
(callback `FETCH_PLACEHOLDERS`), e o índice SQLite responde isso
instantaneamente.

O índice (árvore unificada, mapeamento, `deltaLink` por conta, estado de cada
arquivo) fica num **SQLite** local (`rusqlite`).

## 4. Arquitetura proposta (workspace Cargo)

O núcleo é **portável** e só a camada de montagem depende do sistema
operacional. Isso mantém aberta a porta para Linux sem custo agora (ver §6).

```
acervo/
├─ crates/
│  ├─ graph/     # [portável] cliente HTTP do Graph: auth, delta, download (Range), upload, retry/throttling
│  ├─ index/     # [portável] SQLite: itens por conta, árvore unificada, conflitos, placement
│  ├─ engine/    # [portável] loop de delta por conta, fila de downloads/uploads, cache
│  ├─ winsync/   # [Windows] sync root + placeholders + callbacks via cloud-filter
│  └─ app/       # binário: tray icon, config, CLI de administração
└─ docs/
```

Um eventual `fusemount/` (Linux, crate `fuser`) seria só mais uma camada sobre
o mesmo `engine`.

Bibliotecas candidatas: `tokio`, `reqwest` (rustls), `oauth2`, `keyring`,
`rusqlite`, `serde`/`toml`, `tracing`, `cloud-filter`, `windows`, `tray-icon`.

Interface: começar com **CLI + ícone na bandeja** (`acervo login`,
`acervo status`, `acervo pin jogos/snes`). Uma janela de configurações
(egui ou Tauri) só se fizer falta.

## 5. RetroArch

Tudo fica na nuvem, então manter `jogos\` local está descartado.

O **"Escanear diretório"** calcula o CRC de cada arquivo, o que baixaria a
biblioteca inteira (terabytes). Esse modo **não pode ser usado** na pasta do
Acervo. Mesmo assim, o app deve se proteger: limite de cache com remoção
automática dos arquivos menos usados, para que um scan acidental não encha o
disco.

Opções:

- **B. Escaneamento manual** do RetroArch (casa pelo nome do arquivo e não lê
  o conteúdo). Funciona já na fase 2. Os nomes precisam seguir o padrão
  No-Intro/Redump para casar com as thumbnails.
- **C. Playlists geradas pelo Acervo:** `acervo retroarch playlists` cruza os
  metadados do índice (nome, tamanho e, se o Graph fornecer em contas pessoais,
  o `crc32Hash`) com os DATs da libretro e escreve os `.lpl`. É o equivalente
  ao "scan por CRC" sem baixar nada. A viabilidade depende do teste de hashes
  na fase 1.

Ao **abrir** um jogo, o Windows hidrata o arquivo sob demanda. Para jogos
grandes (PS2/PS3), a primeira abertura demora o tempo do download, e "Sempre
manter neste dispositivo" serve para os que você joga com frequência.

## 6. Servidor Ubuntu (Jellyfin, música)

**Recomendação: no servidor, use rclone e não o Acervo, pelo menos por
enquanto.**

O que o Acervo resolve no Windows (integração com o Explorer, ícones,
"liberar espaço", pin por arquivo) não tem valor num servidor sem tela. Lá só
importa um diretório montado que o Jellyfin consiga ler, e o rclone já faz isso
bem no Linux:

- 4 remotes `onedrive` (um por conta);
- 1 remote **`union`** com `upstreams = od1:Davi od2:Davi od3:Davi od4:Davi`,
  que é exatamente o modelo da §3;
- `rclone mount acervo: /mnt/acervo --read-only --vfs-cache-mode full
  --vfs-cache-max-size <N>G --dir-cache-time 1h ...` como serviço systemd;
- o container do Jellyfin recebe `/mnt/acervo` como volume (bind mount,
  `:ro`). O mount precisa estar ativo **antes** do container subir.

Cuidados no Jellyfin com a mídia na nuvem:
- desligar **extração de imagens de capítulos** e **trickplay**, ou limitar os
  dois a janelas de manutenção, porque ambos leem o arquivo inteiro;
- **monitoramento em tempo real** não funciona sobre FUSE. Use scans
  agendados;
- preferir *direct play* na TV, porque um notebook velho transcodificando 4K
  sofre;
- o primeiro scan só lê cabeçalhos (ffprobe com leituras parciais), o que o
  `--vfs-cache-mode full` atende sem baixar tudo.

Música: o mesmo mount serve a um servidor tipo Navidrome (open source, com
apps Subsonic para TV, PC e celular).

Por que não fazer o Acervo multiplataforma desde já: seria reimplementar no
Linux algo que já existe e funciona. Como o núcleo é portável (§4), um modo
FUSE pode ser adicionado no futuro se o rclone incomodar.

Pontos de atenção:
- **Servidor como leitor:** monte o rclone **read-only**. Quem escreve no
  acervo é o Windows (fase 4), então não há risco de duas ferramentas
  disputarem escrita.
- **Client ID:** registre um app no Entra também para o rclone (ou reuse o
  mesmo, seguindo o passo a passo da documentação do rclone). O ID padrão do
  rclone é compartilhado por todos os usuários e sofre mais throttling.
- **Login sem navegador:** no Ubuntu Server, rode `rclone authorize "onedrive"`
  numa máquina com navegador e cole o token no `rclone config` do servidor.

Alternativa considerada e descartada: o Windows ler o acervo **pelo servidor**
via SMB do mount do rclone. Dispensaria o app Windows, mas depende do notebook
ligado, faz o download passar por ele e perde a integração com o Explorer.

## 7. Fases (app Windows)

| Fase | Entrega | Testável onde |
|---|---|---|
| **0. Spike de auth** | registro no Entra; `acervo login` para as 4 contas; listar `Davi/` de cada uma | Linux/Windows |
| **1. Índice** | delta de todas as contas para o SQLite, só dentro de `Davi/`; árvore unificada; `acervo ls jogos/snes`; relatório de colisões; **verificar quais hashes vêm** | Linux/Windows |
| **2. Montagem só leitura (MVP)** | sync root, placeholders populados sob demanda e hidratação. **Aqui o RetroArch já funciona** (escaneamento manual). | Windows |
| **3. Cache e pin** | limite de cache com remoção dos menos usados, pin/unpin, status no Explorer, delta aplicado nos placeholders | Windows |
| **4. Escrita** | criar/renomear/apagar local → nuvem, placement por espaço livre | Windows |
| **5. Acabamento** | tray, iniciar com o Windows, gerador de playlists RetroArch | Windows |

Em paralelo, e independente: montar o servidor com rclone (§6).

As fases 0–1 são código portável. A cfapi só existe no Windows, então da fase 2
em diante os testes acontecem na sua máquina. Daqui dá para garantir que
compila para `x86_64-pc-windows-*`.

## 8. Decisões registradas

- Começa só leitura, e a escrita vem na fase 4.
- As contas são complementares, sem duplicatas.
- Tudo na nuvem, nada de manter `jogos\` local.
- Raiz do Acervo = união de `Davi/` de todas as contas.
- App próprio só para Windows. O servidor Linux usa rclone, e o núcleo fica
  portável.

## 9. Perguntas em aberto

1. Ponto de montagem e nome no Windows: `C:\Users\<você>\Acervo`?
2. Qual o tamanho do limite de cache local (ex.: 50 GB)?
3. Os nomes das ROMs seguem o padrão No-Intro/Redump? Isso influencia a
   escolha entre escaneamento manual e playlists geradas.
