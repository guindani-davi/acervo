# Acervo

Cliente desktop em Rust para Windows que junta as pastas `Acervo/` de 4 contas pessoais do
OneDrive numa pasta só, `%USERPROFILE%\Acervo`, com arquivos baixados sob demanda (Cloud Files
API, a mesma do OneDrive oficial). Serve principalmente o RetroArch e o Eden (emuladores); filmes,
séries e música ficam num servidor Ubuntu com rclone, fora deste app.

O plano completo, com as decisões e o porquê de cada uma, está em `docs/PLANO.md`. Leia antes de
mudar arquitetura. Onde o trabalho parou e o que vem a seguir: `docs/CONTINUAR.md` (também diz como
montar o ambiente do zero). O `README.md` diz como rodar, a linha de comando e onde ficam os dados.

## Como trabalhar com o usuário

- Responder sempre em português (pt-BR), em texto corrido e direto. Textos da interface também em
  português; rotas, nomes de código e commits técnicos podem misturar.
- Mensagens de commit em português.
- O e-mail e os dados das contas do usuário são privados: não mandar para serviços externos.
- Tokens nunca vão para arquivo em texto: ficam no Gerenciador de Credenciais (crate `keyring`).
  O client ID do Entra (`9ec75fb5-4687-415d-aa2f-93dac06da223`) não é segredo e está no código.
- A interface segue os padrões do repositório `guindani-davi/financeiro` (Angular, DaisyUI) e
  passa pela skill **unslop**. Mudanças visuais: propor e esperar aprovação antes de aplicar.

## Estado atual

- Fases 0, 1 e 2 prontas (tabela na seção 7 do plano). Confirmado no Windows do usuário: login das
  contas, sincronização do índice, pastas aparecendo no Explorer e arquivos abrindo sob demanda.
  O download parcial só acontece com a pasta fora do Defender; neste Windows ela já está excluída.
- RetroArch testado pela pasta (escaneamento manual e um jogo rodando). O Eden estável não lê `.nsz`:
  a nuvem fica só com `.nsz` e o `.nsp` descomprimido fica só local, ignorado pelo app
  (`docs/PLANO.md` §5.4). `acervo-cli stats` mostra quais hashes o OneDrive manda.
- Fase 3 feita (`docs/PLANO.md` §5.2): limite do cache, fixar/liberar (Explorer, Explorar,
  `acervo-cli fixar`/`liberar`/`cache`) e delta aplicado nos placeholders (`engine::local`).
  Fixar, liberar e medição testados no Windows; apagar/renomear da nuvem só por testes.
- Fase 4 feita no código (`docs/PLANO.md` §5.5): `engine::writer` leva para a nuvem arquivos novos
  e alterados, renomear/mover e apagar (com trava de exclusão em massa e lista de ignorados).
  Testada no Windows (criar, alterar, 25 MB em blocos, renomear/mover, apagar, Lixeira, trava em
  massa com `acervo-cli fila confirmar|restaurar`) e no OneDrive real (`acervo-cli teste-escrita`).
- Fase 5 feita (`docs/PLANO.md` §5.6): iniciar com o Windows, bandeja com pausar, instalador com
  a exclusão do Defender e desinstalação que desfaz a pasta (`acervo.exe --uninstall`), passada da
  unslop nas telas. Testados no Windows: instalar por cima, desinstalar e reinstalar; o usuário
  conferiu a pergunta do Defender e a bandeja.
- Análise da aplicação em `docs/ANALISE.md` (achados e ordem das etapas). Etapas 1 (proteções
  pontuais), 2 (registro do estado sincronizado, tabela `synced`, e hash `quickXorHash`) e 3
  (decisões em `engine::plan` e `writer.rs` dividido em `writer/`) feitas e testadas no Windows.
  A etapa 4 foi dividida em 4a, 4b e 4c. A 4a (fase por conta, A7) e as correções de 30–31/12
  (renomear preso, conflito falso, log perdido, `acervo-cli verificar`) estão feitas no código e
  falta testar no Windows; a próxima é a 4b (`docs/CONTINUAR.md`). O comportamento de cada operação
  está em `docs/OPERACOES.md`.

## Estrutura

- `crates/graph`: OAuth (PKCE + loopback) e Microsoft Graph (delta, download por trecho).
- `crates/engine`: contas, índice SQLite, sincronização, backend da pasta, atividade, config. As
  decisões da escrita e da passada da nuvem ficam em `engine::plan` (sem rede nem disco, com
  testes de tabela da matriz de `docs/ANALISE.md`); `engine::writer` e `engine::local` só as
  executam. Caso novo de sincronização: primeiro um caso na tabela, depois o código.
- `crates/mount`: a pasta no Explorer (crate `cloud-filter`). Código real só em `#[cfg(windows)]`.
- `crates/cli`: `acervo-cli` (`sync`, `tree`, `find`, `collisions`, `stats`, `mount`, `unmount`,
  `cache`, `fixar`, `liberar`, `fila [confirmar|restaurar]`, `verificar`, `teste-escrita`).
- `app`: Tauri 2 (comandos, bandeja, eventos). `ui`: Angular 22 zoneless + DaisyUI 5, com APIs
  falsas que deixam a interface abrir no navegador (`npm run dev:ui`).
- Tipos Rust → TypeScript gerados por `ts-rs` ao rodar `cargo test` (em
  `ui/src/app/core/ipc/bindings/`); o CI falha se estiverem desatualizados.

## Comandos

- `npm run dev`: app completo. `npm test`: testes Rust e da interface.
- `cargo clippy --workspace --all-targets -- -D warnings` e `npm run format:check` antes de
  commitar. Em Linux, `cargo clippy -p mount --target x86_64-pc-windows-msvc` checa o código do
  Windows.
- Log do app: `%LOCALAPPDATA%\Acervo\data\acervo.log` (recomeça a cada abertura). Config e
  contas: `%APPDATA%\Acervo\config\config.toml`. Índice: `%LOCALAPPDATA%\Acervo\data\index.sqlite3`.
- Para desfazer a pasta no Windows: sair do app pela bandeja e rodar `acervo-cli unmount`.

## Armadilhas já encontradas (não repetir)

- O Windows pede o conteúdo de cada pasta uma vez e guarda a resposta. Responder vazio antes do
  índice ficar pronto deixa a pasta vazia para sempre: a listagem falha enquanto nenhuma conta
  sincronizou, e depois de cada sincronização as pastas abertas são reativadas
  (`CF_UPDATE_FLAG_ENABLE_ON_DEMAND_POPULATION`, ver `mount::windows::refresh`).
- Placeholder de pasta sem identificador (blob vazio) faz o Explorer mostrar "A operação de nuvem
  é inválida". Pastas usam `FOLDER_BLOB`.
- `GET /me/drive/items/{id}` com `$select` não devolve `@microsoft.graph.downloadUrl` no OneDrive
  pessoal. Pedir o item sem `$select`.
- O Windows repete leituras com falha várias vezes por segundo: o log de falha é limitado a uma
  linha por arquivo por minuto.
- Abrir um `.zip` lê primeiro o fim do arquivo (o índice do zip): trechos de poucos KB na Atividade
  são esperados.
- Escrita (`write_at`) precisa de offset alinhado em 4 KiB e tamanho múltiplo de 4 KiB, exceto no
  fim do arquivo (`mount::align`).
- Programas gravam dentro do Acervo (o RetroArch põe o `.srm` ao lado da ROM; havia um `.nsp`
  descomprimido na pasta do Switch). Esses arquivos ficam só locais e não podem ser apagados nem
  sobrescritos pelo delta da fase 3.
- O Windows não libera espaço na hora com `attrib +U`. Para testar download do zero, liberar com
  `CfDehydratePlaceholder` (handle aberto com escrita, offset 0, tamanho -1).
- A tela Atividade fica só na memória e leituras com sucesso não vão para o log. Não medir download
  pelo tamanho no disco: depois do primeiro trecho, `GetCompressedFileSizeW` e
  `CfGetPlaceholderRangeInfo` (ONDISK) informam o arquivo inteiro. O contador de rede do processo
  também não é confiável. Usar as linhas "trecho baixado" do log (ou a tela Atividade).
- O Windows Defender lê o arquivo inteiro ao abrir, e isso faz o Windows pedir o arquivo todo como
  "necessário": sem exclusão no Defender, não existe download parcial. Com exclusão, a
  `PROGRESSIVE` libera a leitura com 1 a 2 MB e cancela o resto ao fechar (cancelamento é normal,
  não é falha). `PARTIAL` não é suportada pelo Windows. Encerrar o atendimento antes do fim do
  pedido não adianta: o Windows espera até o tempo-limite de 60 s. Detalhes em `docs/PLANO.md` §5.4.
- O Windows disfarça placeholders para os processos: sem reparse point nos atributos (só
  `0x400000` enquanto falta baixar algo) e um placeholder já baixado parece arquivo comum. Não
  filtrar pelo atributo: perguntar o estado de cada item (`mount::local::state`, que liga
  `PHCM_EXPOSE_PLACEHOLDERS` no processo). Arquivo comum responde "não é arquivo de nuvem".
- Logo depois de um download, outro processo (o indexador do Windows) abre o arquivo por alguns
  segundos: liberar falha com "faria com que um oplock fosse danificado" (erro 801). Tratar como
  "em uso" e tentar de novo (`mount::local::retry_busy`).
- Dados antecipados só contam para o Windows depois de gravados: numa leitura sequencial ele pede
  o trecho seguinte enquanto o download anterior ainda chega. Sem `mount::inflight`, cada pedido
  baixava de novo os mesmos bytes. Download grande (fixar) não pode ficar na memória.
- `GET` na URL de uma sessão de upload devolve só `nextExpectedRanges` (sem `uploadUrl`). Links de
  download e de upload são pré-autenticados: erros de rede saem sem a URL (`graph::client::network`).
- Os callbacks de renomear/apagar não são um registro confiável (o Windows pode desfazer a
  exclusão, e um renomear aprovado pode falhar): `engine::writer` guarda a operação e confere o
  disco antes de mexer na nuvem. O Explorer apaga movendo para a Lixeira (renomear para fora).
  Renomear e apagar feitos pelo próprio app não passam pelos callbacks.
- Entre renomear/apagar no PC e a nuvem mudar, o Windows pode pedir a pasta de novo: sem
  `WriteService::hides` na listagem, o nome antigo volta do índice; sem `reconcile_keeping`, a
  passada das mudanças da nuvem apaga o destino do renomear. Renomear também tira a marca de
  sincronizado sem mudar o conteúdo (`plan::untouched` compara a data com a do blob).
- O delta manda itens apagados sem `name` (`DriveItem::name` tem `#[serde(default)]`); sem isso a
  conta inteira para de sincronizar com "error decoding response body".
- Apagar pela Lixeira gera dois avisos (renomear para fora e apagar); o segundo dá 404, tratado
  como apagado.
- O blob dos placeholders mudou para `acervo-f2` (com a data da nuvem); `f1` continua valendo e a
  reconciliação compara só conta e item (`mount_backend::same_item`), senão todo placeholder antigo
  seria liberado.
- Antes de culpar o app por lentidão, comparar com a internet (download público) e com fixar o
  arquivo inteiro: em 26/12/2026 o OneDrive entregava 3,6 MB/s por conexão na conta 3.
- Apagar placeholder pelo próprio app passa pelo callback `delete`: só o processo do Acervo é
  aprovado (apagar pelo Explorer continua recusado até a fase 4).
- Neste Windows o `cargo` não está no PATH de shells antigos: prefixar `C:\Users\Davi\.cargo\bin`.
  Para `npm run build` (instalador), prefixar também `C:\Users\Davi\AppData\Local\Programs\nodejs`,
  senão o script do Tauri falha com "node não é reconhecido".
- `prettier --write` numa pasta troca CRLF por LF em arquivos que não mudaram: rodar só nos
  arquivos alterados, ou desfazer depois os que não aparecem no `git diff`.
- O instalador do Tauri roda o desinstalador da versão antiga ao atualizar ou reinstalar. Os
  ganchos de desinstalar (`app/windows/hooks.nsh`) só agem quando `$EXEDIR != $INSTDIR` e sem
  `/UPDATE`; senão cada atualização desfaria a pasta.
- Desfazer o registro da pasta apaga o que estava só na nuvem e deixa pastas e arquivos baixados
  como comuns. Registrar de novo exige reconhecer a pasta (`index.meta("mount_path")`) e religar
  pastas e arquivos (`WriteService::reclaim_folders`) antes de o Windows listar, ou a população
  esbarra em "arquivo já existente" e a escrita reenviaria tudo como conflito.
- Com o app fechado (ou desconectado, como durante uma atualização), o Windows renomeia, move e
  apaga placeholders sem chamar os callbacks. Um placeholder movido assim continua apontando para
  o item no caminho antigo, e o Windows recria o "duplicado" no lugar antigo a partir do índice:
  apagar esse duplicado apagava o item da nuvem do arquivo movido. `WriteService::adopt_unseen_moves`
  (ao abrir e antes de apagar) transforma isso em renomear na nuvem; `apply_delete` não apaga item
  que o índice não conhece mais. Caso real em 28/12: 61 jogos de PS2 movidos para `ps2/roms`.
- Na abertura, `WriteService::start` (religar e adotar movimentos) roda antes de
  `apply_cloud_changes`: ao contrário, a passada da nuvem apagava do disco o arquivo movido com o
  app fechado. O cache nunca libera placeholder fora de sincronia (`mount::local::dehydrate`).
- A escrita tem uma thread de operações e três de envio (`UPLOAD_WORKERS`), no máximo duas com
  arquivos acima de 64 MB (`MAX_BIG_UPLOADS`, `pick_upload`): com só duas, dois jogos grandes
  seguravam um `.srm` por horas; um envio e uma
  operação nunca mexem no mesmo caminho ao mesmo tempo. Antes, um envio de 25 GB segurou renomear
  e apagar por horas.
- Antes de culpar o app por envio lento, olhar a rede inteira (`Get-NetAdapterStatistics`): em
  28/12 o qBittorrent estava baixando/semeando, o cabo estava a 100 Mbps e Wi-Fi e cabo tinham
  rota padrão com a mesma prioridade.
- Notas de comportamento da Cloud Files API, testadas pelos autores da `cloud-filter`, estão no
  repositório `ho-229/cloud-filter-rs` (`tests/behavior/lifecycle.md` e
  `examples/cloud-mirror/DESIGN.md`).
- Programas que salvam criando o arquivo de novo (`CREATE_ALWAYS`, como `File.WriteAllText`) trocam
  o placeholder por um arquivo comum. Sem o registro (`synced`), isso subia como "(conflito PC)" ou,
  com data e tamanho iguais aos da nuvem, era religado sem enviar. `WriteService::reclaim_file` só
  religa com o hash igual e transforma o resto em alteração do mesmo item.
- Data e tamanho iguais não provam conteúdo igual: marcar como sincronizado passa pelo hash
  (`plan::same_as_synced`). Ler um placeholder para o hash usa `MountHandle::open_local_only`, que
  faz o pedido de dados do próprio app falhar em vez de baixar (o Windows às vezes diz que o arquivo
  está inteiro quando não está).
- O índice de uma conta nunca é esvaziado para sincronizar de novo (`Index::restart_account` só
  sobe a geração; o que a listagem não viu sai em `save_completed`). Índice incompleto parece "a
  nuvem apagou tudo": só conta com fase `ready` (`plan::AccountGate`) tem placeholder apagado ou
  trocado, renomear/apagar/envio na nuvem. `remove_account` é só para desconectar a conta.
- Com `core.autocrlf=true` (padrão do Git para Windows), `cargo test` deixa os arquivos de
  `ui/src/app/core/ipc/bindings/` como modificados só pelo fim de linha: conferir com
  `git diff --ignore-cr-at-eol` e desfazer os que não mudaram de verdade.
- No OneDrive pessoal: gravar `fileSystemInfo.lastModifiedDateTime` muda o `lastModifiedDateTime` do
  item (a data que vai para o placeholder); a `cTag` só muda com o conteúdo (não ao renomear, mover
  ou gravar a data), mas renomear muda a data. Conflito usa a `cTag` do registro.
- Um placeholder lido no caminho novo antes de o renomear chegar à nuvem grava a linha do download
  (`note_downloaded`) no destino. `Index::move_synced` mantém a linha do destino quando é do mesmo
  item; antes, o renomear batia na chave `path_key` e repetia para sempre (30/12, 52 MKVs).
- Renomear no OneDrive muda a data do item, e as linhas de download não têm `cTag`: comparar só a
  data fazia "renomear e logo alterar" virar "(conflito PC)" (31/12, 38 arquivos e 17 GB enviados
  à toa). `plan::cloud_changed` usa `cTag`, depois o hash, e só no fim a data.
- Abrir o Acervo com ele aberto roda `init_logging` antes de a instância única fechar o processo
  novo: só quem segura a trava `acervo.lock` troca os logs.
- O Python mostra `Errno 22` para os erros de arquivo de nuvem que não conhece: é um pedido de
  dados que falhou, não um caminho inválido. O motivo fica no log do app.
