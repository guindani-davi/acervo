# Acervo — plano inicial

Cliente desktop (Windows, Rust) que junta várias contas pessoais do OneDrive numa
**única pasta local**, com a mesma experiência do cliente oficial: arquivos que
aparecem no Explorer, baixados sob demanda, com opção de "manter sempre neste
dispositivo" ou "liberar espaço".

## 1. O problema

- São 4 contas pessoais do OneDrive, todas com a mesma estrutura:
  `Acervo/jogos`, `Acervo/livros`, `Acervo/filmes`, `Acervo/séries`, `Acervo/músicas`, ...
- As contas são **complementares**: nenhum arquivo aparece em mais de uma.
- Escala: 3 contas de 1 TB cheias e uma 4ª com ~950 GB em `Acervo/`. Essa 4ª
  conta também tem outras pastas na raiz (ex.: `Josiane/`), que **não** entram no
  acervo. São ~4 TB e centenas de milhares de arquivos (ROMs até PS3+).
- **Nada cabe localmente:** tudo fica na nuvem e é baixado sob demanda.
- O cliente oficial só aceita **uma** conta pessoal por usuário do Windows.
- Consumidores do acervo:
  - **Windows:** RetroArch (jogos), Explorer, leitores de livros etc.
  - **Servidor Ubuntu (notebook):** Jellyfin (filmes/séries), um servidor de
    música, todos servindo a TV e outros aparelhos.

Objetivo: uma pasta como `%USERPROFILE%\Acervo\` que é a **união das pastas
`Acervo/` de todas as contas**. Nela, `Acervo\jogos\` soma os `Acervo/jogos` de
todas as contas, `Acervo\filmes\` soma os `Acervo/filmes`, e assim por diante.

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

**Client ID do Acervo:** `9ec75fb5-4687-415d-aa2f-93dac06da223`. Não é segredo:
fica no código como valor padrão e pode ser trocado na configuração.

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

- Registra-se uma **sync root** (ex.: `%USERPROFILE%\Acervo`). Ela aparece no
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

A **raiz** da pasta local é a união das pastas `Acervo/` de cada conta. A
pasta-base é configurável por conta, e o que fica fora dela (ex.: `Josiane/`) é
ignorado. Cada arquivo local aponta para `(conta, itemId)`.

```
Conta A: Acervo/jogos/snes/a.sfc          ┐
Conta B: Acervo/jogos/snes/b.sfc          ├─►  Acervo\jogos\snes\{a,b}.sfc
Conta B: Acervo/filmes/X (2001)/X.mkv     ├─►  Acervo\filmes\X (2001)\X.mkv
Conta D: Acervo/jogos/gba/x.gba           ┘    Acervo\jogos\gba\x.gba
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

## 4. Arquitetura e interface

### 4.1 Processo único com Tauri

O Acervo é **um app Tauri 2**: um único executável em que o motor Rust e a
interface Angular vivem juntos.

- O **motor** (índice, sincronização, callbacks da cfapi) roda o tempo todo,
  porque o Windows precisa dele para entregar os arquivos.
- O **ícone na bandeja** fica sempre presente e mostra o estado (ok,
  sincronizando, erro, conta precisando de login). O menu tem *Abrir*,
  *Pausar sincronização*, *Abrir pasta Acervo* e *Sair*.
- A **janela** só existe quando aberta. Ao fechar, ela é **destruída**, não
  escondida, e o WebView2 libera a memória (~100 MB). Sem janela, sobra só o
  motor, com poucos MB. É isso que mantém o app leve.
- O WebView2 já vem no Windows 10/11, então o instalador fica com poucos MB,
  bem diferente de um app Electron.

Alternativa descartada: um serviço em segundo plano separado de uma GUI que se
conecta a ele via pipe. Isso daria mais isolamento, mas dois processos, um
protocolo próprio e mais complexidade para um app de um usuário só.

### 4.2 Estrutura do repositório

O núcleo continua **portável** e só a camada de montagem depende do sistema
operacional (ver §6).

```
acervo/
├─ Cargo.toml              # workspace
├─ crates/
│  ├─ graph/               # [portável] cliente HTTP do Graph: auth, delta, download (Range), upload, retry/throttling
│  ├─ index/               # [portável] SQLite: itens por conta, árvore unificada, colisões, placement
│  ├─ engine/              # [portável] loop de delta por conta, fila de transferências, cache, eventos
│  ├─ winsync/             # [Windows] sync root + placeholders + callbacks via cloud-filter
│  └─ cli/                 # [portável] CLI de diagnóstico (testes no Linux, depuração)
├─ app/                    # Tauri (Rust): commands, eventos, tray, liga engine + winsync (é o src-tauri)
├─ ui/                     # Angular (front-end da janela)
├─ package.json            # workspace npm (ui), prettier, husky, como no Financeiro
└─ docs/
```

Bibliotecas candidatas no Rust: `tauri` (com `tray-icon`), `tokio`, `reqwest`
(rustls), `oauth2`, `keyring`, `rusqlite`, `serde`/`toml`, `tracing`,
`cloud-filter`, `windows` e `ts-rs` (ver §4.4).

### 4.3 Interface: Angular + DaisyUI, nos padrões do Financeiro

A interface segue o `docs/arquitetura/03-frontend.md` do repositório
**financeiro**, com as adaptações abaixo:

| Tema | No Acervo |
|---|---|
| Framework | **Angular 22**: zoneless, OnPush, Signal Forms, `rxResource`, controle de fluxo nativo, Vitest. Nada experimental |
| Estilo | **Tailwind 4 + DaisyUI 5**, cores só dos papéis do tema, temas do DaisyUI escolhidos em Configurações › Aparência (Automático claro/escuro ou Fixo) |
| Ícones / fontes | lucide (`@lucide/angular`, 18 px, traço 1,5), IBM Plex Sans + IBM Plex Mono (tamanhos, contagens e caminhos em mono) |
| Pastas | Por feature (`core/`, `ui/`, `layout/`, `features/<x>/{data,state,pages,forms}`), uma feature não importa outra, `ui/` só com `input()`/`output()` |
| Nomes | `account-list.ts`, `IAccountsApi`, `AccountsStore`, `AccountMapper`, prefixo `app-`, textos em português, rotas em inglês |
| Prettier / editorconfig | Os mesmos do Financeiro (`singleQuote`, `printWidth: 100`, etc.) |
| Acabamento | Passes da skill **unslop** nas telas, como no Financeiro |

A diferença central está na camada de dados. No Financeiro o front fala HTTP
com o Nest; aqui ele fala com o Rust pelo **IPC do Tauri**:

| Financeiro | Acervo |
|---|---|
| `implementations/accounts.http-api.ts` (`HttpClient`) | `implementations/accounts.tauri-api.ts` (`invoke('list_accounts')`) |
| recarregar ao voltar para a aba | **eventos** do Rust (`listen('sync-progress')`, `listen('transfer-updated')`) atualizam os stores em tempo real |
| interceptores de auth/token | não existem: os tokens ficam no Rust e no Gerenciador de Credenciais, e o front **nunca** os vê |
| fakes das APIs nos testes | os mesmos fakes também permitem rodar `ng serve` no navegador, sem Tauri, para iterar no visual |

O contrato abstrato (`IAccountsApi`) continua igual. Só a implementação muda,
e por isso o padrão do Financeiro se encaixa sem esforço.

### 4.4 Tipos compartilhados Rust ↔ TypeScript

O papel do `@financeiro/shared` aqui é cumprido por **tipos gerados a partir
do Rust** com `ts-rs`: as structs dos commands e eventos recebem
`#[derive(TS)]` e o build gera `ui/src/app/core/ipc/bindings/*.ts`. Se um tipo
mudar no Rust e o front não acompanhar, o build do Angular quebra. Um teste
falha se os bindings estiverem desatualizados, como a lista de temas do
Financeiro. O `tauri-specta`, que geraria até as chamadas, foi descartado por
ainda não ter versão estável.

### 4.5 Telas

| Tela | Conteúdo | Fase |
|---|---|---|
| **Início** | estado geral, um card por conta (e-mail, uso/cota em barra, último sync, situação), uso do cache (x de 50 GB), transferências em andamento, alertas | 1 |
| **Contas** | adicionar conta (abre o navegador para o login), reautenticar, remover, pasta-base por conta (padrão `Acervo/`) | 0 |
| **Explorar** | a árvore unificada vinda do índice: navegar, **buscar por nome no acervo inteiro** (instantâneo, sem tocar na nuvem), ver em que conta está cada item, tamanho e estado (só nuvem / parcial / local / fixado). Ações: fixar, liberar espaço, abrir no Explorer | 1 (navegar e buscar), 3 (ações) |
| **Atividade** | fila de downloads/uploads com progresso, histórico recente, erros com detalhe | 2 |
| **Configurações** | pasta local, **limite do cache** (campo simples, vale na hora), intervalo de sincronização, iniciar com o Windows, Aparência (tema) | 1–3 |
| **Colisões** | arquivos com o mesmo caminho em contas diferentes (não deveriam existir, então a tela serve de verificação) | 1 |
| *(fase 4)* **Destino de gravação** | política de placement e espaço livre por conta | 4 |

Layout desktop: barra lateral fixa (`drawer lg:drawer-open`) com os destinos.
É um app só de desktop, então não precisa de `dock` para celular.

## 5. Leitura sob demanda, cache e emuladores

### 5.1 Hidratação parcial (requisito de projeto)

Quando um programa lê um trecho de um placeholder, o Windows informa ao app
**qual intervalo de bytes** foi pedido. O Acervo baixa **só esse intervalo**,
com algum read-ahead, usando `Range` no Graph, e o arquivo fica *parcialmente*
hidratado. Isso é essencial porque muitos programas só leem o cabeçalho:

- o Eden lê os metadados de cada jogo de Switch (título, ícone) para montar a
  lista;
- o Jellyfin/ffprobe lê cabeçalhos de vídeo;
- arquivos `.7z`/`.zip` guardam o índice do conteúdo num trecho pequeno.

Com hidratação parcial, montar listas custa megabytes e não terabytes. Quanto
cada programa lê de fato será medido na fase 2.

### 5.2 Cache local

- Limite padrão: **50 GB** (base 1024, como o Windows mostra), em
  Configurações › Sincronização ou `cache-limit-gb` no `config.toml`. Vale na
  hora, sem reiniciar.
- Conta o que está de fato no disco (`OnDiskDataSize` de cada placeholder,
  somando trechos parciais). Fixados aparecem à parte e não contam.
- Ao passar do limite, os arquivos usados há mais tempo voltam a ser
  placeholders até o cache ficar em 90% do limite. "Usado" é o mais recente
  entre o último download feito pelo app (tabela `local_use` do índice) e o
  último acesso registrado pelo Windows. Arquivos abertos ficam para a próxima.
- A medição roda 15 s depois de cada rajada de downloads e a cada 5 minutos.
- Isso também protege contra um scan acidental que tente ler tudo.

**Fase 3 (26/12/2026):**

- Fixar ("Sempre manter neste dispositivo", pelo Explorer, pela tela
  Explorar ou `acervo-cli fixar`) baixa o arquivo inteiro em segundo plano, um
  por vez; numa pasta, cria os placeholders das subpastas que ninguém abriu e
  fixa tudo. Liberar apaga a cópia local e volta o pin ao normal, para uma
  leitura posterior não ser desfeita. Testado no Windows: arquivo, pasta,
  liberar logo depois de baixar e leitura parcial (5 MB de 193 MB contados como
  5 MB).
- Limite testado no Windows com 1 GB: lido um `.nsz` de 1,3 GB inteiro, o app
  liberou primeiro o arquivo usado há mais tempo e depois o `.nsz`; na primeira
  passada o `.nsz` ainda estava aberto e saiu na seguinte.
- **Leitura sequencial (26/12/2026):** ler 1,3 GB de uma vez levou 421 s. Para
  cada leitura de 8 MB do programa, o Windows faz dois pedidos ao mesmo tempo
  (4 KB e o resto), e dados antecipados só contam depois de gravados: enquanto
  um download ainda chegava, o pedido seguinte baixava os mesmos bytes de novo.
  Mudanças:
  - read-ahead que cresce em leitura sequencial: 4 MB, dobra a cada pedido
    seguido, até 64 MB; volta a 4 MB quando o acesso salta (`mount::readahead`);
  - pedido que cai num download em andamento espera os bytes e entrega da
    memória, sem ir à rede (`mount::inflight`). Só downloads de até 64 MB ficam
    na memória; fixar (arquivo inteiro) vai direto para o disco.

  Resultado: de centenas de pedidos com dados repetidos (até 10 downloads de
  64 MB ao mesmo tempo) para 26 downloads e 1,3 GB baixados para 1,1 GB lidos.
  Acesso aleatório continua pequeno (4 KB no fim de um `.7z` baixou 6,9 KB). A
  velocidade não melhorou nessa medição porque o OneDrive estava entregando uns
  3,6 MB/s por conexão (a internet media 59 MB/s; fixar o `.nsz` inteiro, num
  pedido só, também deu 3,6 MB/s, contra 37 MB/s três dias antes), provavelmente
  limite depois de vários GB baixados nos testes. Medir de novo com o OneDrive
  normal; se a conexão única for o teto, baixar trechos grandes em paralelo.
- Ao conectar, o app confere os pins de tudo que está no disco: fixar ou
  liberar marcado com o app fechado (pelo Explorer ou pela CLI) é cumprido
  quando ele abre.
- O delta é aplicado nos placeholders que já existem no disco, depois de cada
  sincronização e ao conectar: some o que foi apagado, renomeado ou movido (o
  nome novo aparece quando a pasta é aberta de novo), o que mudou de conteúdo
  tem tamanho e data atualizados e a cópia local liberada (se estava fixado,
  baixa de novo). Pasta apagada na nuvem só sai se dentro só houver
  placeholders. Arquivos comuns e placeholders alterados no computador nunca são
  tocados. Coberto por testes; ainda sem teste com mudança real na nuvem.
- O Windows libera sozinho, com o tempo, trechos de arquivos não fixados
  (`AutoDehydrationAllowed`): em três dias, todos os trechos baixados na fase 2
  tinham voltado a ficar só na nuvem.

### 5.3 Como o RetroArch monta a biblioteca

A biblioteca do RetroArch são **playlists**: arquivos `.lpl` (JSON) com uma
entrada por jogo (caminho do arquivo, nome exibido, core e, opcionalmente,
CRC). "Escanear" é só uma forma de gerar esses `.lpl`:

| Modo | Como funciona | Com arquivos na nuvem |
|---|---|---|
| **Escanear diretório** | abre cada arquivo, calcula o CRC do conteúdo (ou lê o serial do disco) e procura no banco da libretro | lê os arquivos (a ROM dentro do `.7z`, a ISO inteira). **Custo potencialmente enorme. Não usar na pasta do Acervo** sem medir antes. |
| **Escaneamento manual** | lista os arquivos da pasta pela extensão e usa o nome do arquivo como nome do jogo | só lista a pasta, que vem do índice. **Não baixa nada.** Desligar a opção *"Procurar dentro de arquivos compactados"*. |

O nome do arquivo só importa para as **capas/thumbnails**: o RetroArch as
busca pelo nome exibido. Os nomes do Vimm's Lair, como
`Pokemon X (USA) (En,Fr,Es) (Rev 1).7z`, são praticamente o padrão
No-Intro/Redump que o servidor de thumbnails usa, então a maioria deve casar.
O jogo roda de qualquer jeito, independente do nome.

**Decisão:** usar escaneamento manual. A ideia de o Acervo gerar playlists a
partir dos metadados da nuvem (CRC do OneDrive) foi **descartada**: como as
ROMs são `.7z`, o CRC que o OneDrive conhece é o do arquivo compactado, não o
da ROM, e não casa com o banco da libretro. Sobraria só o nome, que é o que o
escaneamento manual já usa.

Observação ainda não verificada: para cores que não abrem `.7z` direto (ex.:
PS2), o RetroArch extrai o jogo para uma pasta temporária antes de rodar. O
primeiro uso de um jogo grande custa o download mais a extração.

**Medido na fase 2 (23/12/2026):** o escaneamento manual de
`Jogos\retroarch\roms\game boy` gerou a playlist apontando para o Acervo. A
opção de olhar dentro dos compactados estava ligada (o caminho termina em
`.zip#...gb`), o que só lê o índice do zip, no fim do arquivo. Abrir o Pokemon
Yellow (`.zip` de 495 KB, liberado antes do teste) baixou o arquivo e o jogo
carregou (CRC conferido no log do RetroArch). Como o read-ahead é de 4 MB, um
arquivo desse tamanho vem inteiro de qualquer jeito.

O fluxo desejado já é este: o escaneamento manual lista os jogos sem baixar, e
o jogo só é baixado quando é aberto. Falta medir o escaneamento manual com as
ROMs liberadas e com `.7z`.

**Saves dentro do Acervo:** com `savefiles_in_content_dir = "true"` (e
`savestates_in_content_dir`), o RetroArch grava o `.srm` ao lado da ROM, ou
seja, dentro da pasta do Acervo. Enquanto o app for só leitura, esse arquivo
fica só local (deixa de ser placeholder e não sobe para a nuvem). Até a fase 4,
o RetroArch deve salvar fora do Acervo (`savefiles_in_content_dir = "false"`,
pastas `saves`/`states` do próprio RetroArch). A fase 3, ao aplicar o delta,
não pode apagar nem sobrescrever arquivos locais que não são placeholders.

### 5.4 Outros emuladores (Eden/Switch)

Ficam fora do RetroArch e têm o próprio "diretório de jogos", que lê o
cabeçalho de cada arquivo.

**Medido na fase 2 (23/12/2026), Eden v0.2.1:** o Eden **não lista `.nsz`**
(NSP comprimido). Com `Jogos\switch\roms` como diretório de jogos (busca em
subpastas ligada, configuração mantida), ele mostrou só o `.nsp` que o usuário
descomprimiu localmente dentro do Acervo, e não pediu nenhum byte dos 81 GB de
`.nsz`.

**Suporte a NSZ no Eden:** entrou no `master` em 26/10/2026 (PR #4552, "Support
block-compressed NSZ and XCZ"), depois da v0.2.1 (01/06/2026, a estável mais
recente). Só existe nas builds nightly. Ele aceita apenas NSZ **em blocos**
(`nsz -B`): o NSZ *solid* fica fora da lista de jogos e só pode ser instalado
na NAND. O `.nsz` conferido (Let's Go Pikachu, sem `NCZBLOCK` depois das
seções) é **solid**, e os outros provavelmente também (mesma origem). Ryujinx/Ryubing não leem NSZ; o Citron não está
claro.

NSZ em blocos combina com a hidratação parcial, porque dá para descomprimir um
trecho sem ler o arquivo todo. O solid exige ler tudo desde o começo.

**Decisão (23/12/2026):** enquanto o Eden estável não ler NSZ, a nuvem guarda
só `.nsz`. Para jogar, o usuário descomprime para `.nsp` ao lado do `.nsz`,
dentro do Acervo, e esse `.nsp` fica só local. Consequências:

- fase 3: o delta e a remoção por limite de cache nunca apagam nem sobrescrevem
  arquivos locais que não são placeholders;
- fase 4: a escrita tem uma lista de ignorados (começando por `*.nsp`) que nunca
  sobe para a nuvem.

Alternativa ainda aberta: recomprimir a biblioteca em blocos (`nsz -B`) e usar
o Eden nightly (ou a próxima estável), o que dispensa o `.nsp` local.

**Leitura de cabeçalho (investigado em 23/12/2026):** ler 4 KB do início de um
arquivo liberado faz o Windows pedir o **arquivo inteiro** como "necessário"
(`.nsz` de 1,3 GB, `.7z` de 193 MB), e a leitura só volta quando tudo chega
(uns 35 s para 1,3 GB, cerca de 37 MB/s). A hidratação parcial, que é a base de
§5.1, não está acontecendo para leituras de programas comuns. O que já se sabe:

- a política `PARTIAL` não é suportada pelo Windows (aviso na documentação de
  `CF_HYDRATION_POLICY_PRIMARY`) e age como a `FULL`. O registro passou para
  `PROGRESSIVE`, mas o pedido continuou sendo o arquivo inteiro;
- entregar só um pedaço e encerrar o atendimento não funciona: o Windows espera
  o resto do mesmo pedido até o tempo-limite de 60 s;
- tanto faz abrir com cache, sem cache ou com acesso aleatório;
- **causa confirmada: o Windows Defender.** O escaneamento em tempo real lê o
  arquivo inteiro ao abrir, no processo de quem abriu (por isso o log mostra o
  programa, e não o `MsMpEng`). Com `C:\Users\Davi\Acervo` excluído do Defender
  (teste temporário, já desfeito), a leitura de 4 KB voltou em 1,4 s, o
  cabeçalho do `.nsz` em 0,55 s e o `.7z` em 2,2 s. Cada um baixou 1 a 2 MB, e o
  resto foi cancelado quando o arquivo foi fechado (comportamento da
  `PROGRESSIVE`). Sem a exclusão, a mesma leitura no `.7z` voltou a baixar os
  193 MB.

**Decisão (23/12/2026):** a pasta `C:\Users\Davi\Acervo` fica excluída do
Defender (`Add-MpPreference -ExclusionPath`, aplicado). Com isso, uma leitura
de 4 KB vira um pedido de 4096 bytes, e o app baixa o read-ahead (uns 3 MB) e
para quando o arquivo fecha. O custo: os arquivos da pasta não são escaneados
ao abrir. Alternativas consideradas: excluir só `retroarch.exe` e `eden.exe`
(o resto continuaria baixando arquivos inteiros) ou não excluir nada (cada
arquivo aberto vem inteiro). O instalador da fase 5 precisa orientar ou fazer
essa exclusão.

O log do app agora tem uma linha "trecho baixado" por pedido (processo, início,
bytes, tamanho pedido, tempo do link, do primeiro byte e total): é a forma
confiável de medir quanto cada programa baixa.

### 5.5 Escrita (fase 4)

**Implementada em 27/12/2026** (`engine::writer`, `engine::write_rules`, callbacks em
`mount::windows`). O que muda na pasta vai para a nuvem:

- **Arquivo novo ou alterado:** o observador da pasta avisa; depois de 5 s sem mudança e sem
  nenhum programa gravando (o arquivo é aberto deixando os outros só lerem), ele sobe. Até 4 MB
  numa chamada; acima disso, sessão de upload em blocos de 10 MB, guardada no índice para
  continuar depois de reabrir o app. Arquivo novo nunca sobrescreve (`conflictBehavior=fail`).
  Depois do envio, o arquivo vira placeholder ligado ao item, com a data da nuvem, e o índice já
  recebe o item (o delta que vem depois não muda nada). Se mudar durante o envio, sobe de novo.
- **Destino:** a conta que já tem mais da pasta de destino; entre essas, a de mais espaço livre.
  Conta que não comporta o arquivo mais 1 GB de folga é pulada, e as pastas que faltam são criadas
  na próxima. Nenhuma conta com espaço: o arquivo fica só local e aparece como problema.
- **Conflito:** o placeholder guarda a data da nuvem em que foi criado (formato `acervo-f2`). Se a
  nuvem mudou desde então, a versão do computador sobe como "nome (conflito PC).ext" e a da
  nuvem volta com o nome original. A troca de conteúdo usa `If-Match` com o eTag lido antes.
- **Renomear e mover:** dentro da mesma conta (`PATCH`); a pasta de destino é criada na conta se
  faltar. Pasta que existe em várias contas é renomeada em todas. Renomear para um caminho que já
  existe no índice, para um nome ignorado ou para fora do Acervo é recusado. Mover para a Lixeira
  do Windows é o jeito do Explorer apagar e vira exclusão.
- **Apagar:** vai para a lixeira do OneDrive. A operação fica no índice (`write_ops`) e só vai
  para a nuvem depois de conferir que o item sumiu mesmo do disco (o Windows pode desfazer uma
  exclusão). Acima de 50 arquivos ou 5 GB de uma vez, espera confirmação na tela Início
  ("Apagar na nuvem" ou "Restaurar").
- **Ignorados:** `*.nsp`, `~$*`, `*.tmp`, `*.part`, `*.crdownload`, `.~lock.*`, `desktop.ini`,
  `Thumbs.db`, editáveis em Configurações. Valem para o nome de qualquer parte do caminho.
- Ao abrir, a pasta é percorrida atrás de arquivos comuns e placeholders alterados com o app
  fechado. `acervo-cli fila` mostra o mesmo sem o app.

Testado contra o OneDrive real com `acervo-cli teste-escrita` (16 verificações: pasta, envio
pequeno e em blocos, sessão retomada, `If-Match`, nome repetido recusado, renomear, mover,
apagar). Notas do teste: a consulta de uma sessão de upload (`GET uploadUrl`) não devolve o
`uploadUrl`; e links de download/upload são pré-autenticados, então erros de rede vão para o log
sem a URL.

**Testado no Windows em 27/12/2026**, em `Acervo/_teste-acervo`: arquivo novo (pasta criada na
nuvem), arquivo de 25 MB em blocos, alteração, `.nsp` ignorado, renomear arquivo e pasta, mover
para pasta criada no PC, apagar de vez, apagar pela Lixeira, trava de exclusão em massa (60
arquivos segurados; restaurar e confirmar pelo `acervo-cli fila`). Problemas achados e corrigidos
no teste:

- Entre renomear/apagar no PC e a nuvem mudar, o Windows pode pedir a pasta de novo, e o nome
  antigo voltava do índice: a listagem esconde itens com operação pendente (`WriteService::hides`).
- A passada que aplica as mudanças da nuvem apagava o destino de um renomear que o índice ainda
  não conhecia: ela agora pula esses caminhos (`local::reconcile_keeping`).
- Renomear tira a marca de sincronizado sem mudar o conteúdo: placeholder com a mesma data da
  nuvem guardada no blob é tratado como não alterado (não sobe de novo).
- Renomear pasta não gravava o nome novo no índice antes de recalcular os caminhos.
- O delta manda itens apagados sem `name`: a leitura falhava e a conta parava de sincronizar (já
  acontecia antes da fase 4 numa das contas).
- O `.srm` do Pokemon Yellow já existia na nuvem com outro conteúdo: a versão do PC subiu como
  "(conflito PC)" e a da nuvem voltou com o nome original. Fica para o usuário escolher qual
  manter.

### 5.6 Acabamento (fase 5)

- **Iniciar com o Windows:** `start-with-windows` no `config.toml` (padrão: ligado), editável em
  Configurações › Sincronização. O app instalado grava `HKCU\...\Run\Acervo` com
  `acervo.exe --minimized` (abre só na bandeja) a cada abertura e ao salvar; a versão de
  desenvolvimento nunca se registra (`app/src/autostart.rs`).
- **Bandeja:** Abrir o Acervo, Abrir pasta Acervo, Pausar/Retomar sincronização e Sair. A dica do
  ícone mostra primeiro o que pede atenção (conta sem login, exclusões esperando, erro, envios,
  buscando mudanças, tudo sincronizado). Pausar para o delta e a fila de escrita; leituras seguem
  normais. A pausa não fica gravada.
- **Instalador** (NSIS por usuário, ganchos em `app/windows/hooks.nsh`):
  - ao instalar (não em atualização nem em modo silencioso), pergunta uma vez se exclui
    `%USERPROFILE%\Acervo` do Defender; se sim, roda `Add-MpPreference` com elevação;
  - ao desinstalar, fecha o app, roda `acervo.exe --uninstall` (desfaz o registro da pasta e tira
    da inicialização; com "apagar dados", também apaga os tokens do cofre) e oferece tirar a
    exclusão do Defender. Com "apagar dados", remove `%APPDATA%\Acervo` e
    `%LOCALAPPDATA%\Acervo\data`. A pasta Acervo com os arquivos baixados fica;
  - o instalador do Tauri roda o desinstalador antigo ao atualizar/reinstalar, da própria pasta do
    app (`$EXEDIR == $INSTDIR`) ou com `/UPDATE`: nesses casos os ganchos não fazem nada.
- **Registro desfeito e refeito:** desfazer o registro (desinstalar, `acervo-cli unmount`) apaga do
  disco o que estava só na nuvem e transforma pastas e arquivos baixados em comuns. Ao registrar de
  novo, o app reconhece a pasta (guarda a última pasta registrada no índice; sem essa marca, vale
  se tudo o que está na raiz também está no índice) e religa pastas conhecidas e arquivos iguais ao
  item da nuvem (mesmo tamanho e mesma data) antes de o Windows listar as pastas, sem reenviar
  nada. Testado no Windows: 8 pastas e 74 arquivos religados, nenhum envio.
- **Depois da fase 5 (28/12):** movimentos feitos sem o app conectado viram renomear na nuvem
  (identidade do placeholder × caminho no índice), exclusões não apagam item movido nem item que
  o índice não conhece mais, renomear/apagar têm thread própria, dois envios ao mesmo tempo em
  blocos de 40 MiB, "fixar" baixa em 4 conexões de 16 MiB e o log anterior fica em
  `acervo.log.1`. O comportamento de cada operação está em `docs/OPERACOES.md`.
- **Unslop:** cores das contas (primary, secondary, accent, info) iguais em marcadores, barra do
  acervo e cards; opção escolhida visível nos seletores em grupo; Início com a pasta no cabeçalho,
  resumo do acervo numa linha e "Restaurar" como ação principal das exclusões; Explorar com o
  caminho a partir de "Acervo" e "—" quando não há estado; barras finas na Atividade.

## 6. Servidor Ubuntu (Jellyfin, música)

**Recomendação: no servidor, use rclone e não o Acervo, pelo menos por
enquanto.**

O que o Acervo resolve no Windows (integração com o Explorer, ícones,
"liberar espaço", pin por arquivo) não tem valor num servidor sem tela. Lá só
importa um diretório montado que o Jellyfin consiga ler, e o rclone já faz isso
bem no Linux:

- 4 remotes `onedrive` (um por conta);
- 1 remote **`union`** com `upstreams = od1:Acervo od2:Acervo od3:Acervo od4:Acervo`,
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

### 6.1 Versão web (futuro, não planejada agora)

O que uma versão web acrescentaria hoje é pouco:
- **Consumir mídia** de qualquer aparelho já é papel do Jellyfin, do servidor
  de música e, se quiser, de um servidor de livros (Kavita/Komga) sobre o mesmo
  mount do rclone;
- **jogos** não rodam no navegador;
- **gerenciar cada conta** (upload, mover, lixeira) o onedrive.com já faz.

O que sobraria é a visão unificada e a busca no acervo inteiro pelo celular ou
por outro PC. Se isso fizer falta, o caminho é:

- um binário `acervo-server` (axum) no notebook, usando os mesmos crates
  portáveis `graph`/`index`/`engine`, com o índice sempre atualizado e os
  tokens guardados num lugar só;
- a **mesma interface Angular**, com implementações HTTP dos contratos
  (`accounts.http-api.ts` ao lado de `accounts.tauri-api.ts`). É exatamente o
  padrão do Financeiro;
- acesso só pela rede de casa ou por VPN (Tailscale), **nunca** com porta
  aberta na internet, porque o servidor guarda acesso às 4 contas.

Alternativa descartada: um site estático que fala direto com o Graph no
navegador. Cada aparelho teria que logar as 4 contas, e montar a árvore unificada
exigiria listar centenas de milhares de itens a cada visita.

## 7. Fases (app Windows)

| Fase | Entrega | Testável onde |
|---|---|---|
| **0. Base + auth** ✔ | registro no Entra; esqueleto Tauri + Angular (DaisyUI, temas, lateral); tela **Contas** com login das 4 contas; listar `Acervo/` de cada uma | Linux/Windows |
| **1. Índice** ✔ (falta ver quais hashes vêm: `acervo-cli stats`) | delta de todas as contas para o SQLite, só dentro de `Acervo/`; árvore unificada; telas **Início**, **Explorar** (navegar/buscar) e **Colisões**; **verificar quais hashes vêm** | Linux/Windows |
| **2. Montagem só leitura (MVP)** ✔ no Windows: pastas aparecem, um `.zip` abre pelo Explorer e o RetroArch roda pela pasta. Eden não abre `.nsz` (§5.4) | sync root, placeholders populados sob demanda e **hidratação parcial por intervalo**. **Aqui o RetroArch já funciona** (escaneamento manual). Tela **Atividade**. Medir quanto RetroArch/Eden leem. | Windows |
| **3. Cache e pin** ✔ no Windows: fixar/liberar (Explorer, Explorar e CLI), cache medido e limite liberando os usados há mais tempo. Delta nos placeholders coberto por testes, sem teste real com mudança na nuvem | limite de cache configurável na tela Configurações (50 GB padrão), ações de fixar/liberar no Explorar, com remoção dos menos usados, pin/unpin, status no Explorer, delta aplicado nos placeholders | Windows |
| **4. Escrita** ✔ no Windows: criar, alterar, arquivo grande, renomear, mover, apagar, Lixeira e trava de exclusão em massa (§5.5) | criar/renomear/apagar local → nuvem, placement por espaço livre | Windows |
| **5. Acabamento** ✔ no Windows: iniciar com o Windows, instalar por cima, desinstalar e reinstalar religando a pasta (§5.6). Falta ver a pergunta do Defender e a bandeja com clique | iniciar com o Windows, instalador, passes do unslop | Windows |

Em paralelo, e independente: montar o servidor com rclone (§6).

As fases 0–1 são código portável. A cfapi só existe no Windows, então da fase 2
em diante os testes acontecem na sua máquina. Daqui dá para garantir que
compila para `x86_64-pc-windows-*`.

## 8. Decisões registradas

- Começa só leitura, e a escrita vem na fase 4 (feita, §5.5).
- As contas são complementares, sem duplicatas.
- Tudo na nuvem, nada de manter `jogos\` local.
- Raiz do Acervo = união das pastas `Acervo/` na raiz de cada conta.
- Pasta local: `%USERPROFILE%\Acervo`.
- Cache local: 50 GB, configurável e fácil de mudar.
- RetroArch: escaneamento manual. O app não gera playlists.
- Interface gráfica: Tauri 2 + Angular 22 + DaisyUI, nos padrões do Financeiro, com tray e janela destruída ao fechar.
- Versão web: **não agora**. A porta fica aberta pelo desenho (núcleo portável,
  contratos `I*Api` na interface), e a decisão será reavaliada depois da fase 4.
  Se vier, roda no notebook Ubuntu (ver §6.1).
- App próprio só para Windows. O servidor Linux usa rclone, e o núcleo fica
  portável.

## 9. Perguntas em aberto

Nenhuma bloqueante. Próximo passo: client ID do registro no Entra → fase 0.
