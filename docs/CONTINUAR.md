# Continuar depois de formatar o PC

Guia para retomar o Acervo num Windows novo, com o Claude Code, do ponto em que o trabalho parou
em 29/12/2026. Tudo o que importa para continuar está neste repositório: o plano (`PLANO.md`), a
análise com o que falta (`ANALISE.md`), o comportamento de cada operação (`OPERACOES.md`) e as
instruções e armadilhas para o Claude (`CLAUDE.md`, na raiz). O Claude não guardou nada em
memória fora do repositório.

## 1. Antes de formatar

Formatar apaga `%USERPROFILE%\Acervo` e os dados do app. O que está na nuvem não é afetado; o que
existe só neste PC se perde.

- [ ] **Commits no GitHub.** `git status` sem nada pendente e `git log origin/<branch>..HEAD` vazio
      (a branch de trabalho é `claude/epic-feynman-icr459`, que também é a padrão no GitHub).
- [ ] **Nada esperando para subir.** Com o app aberto, `acervo-cli fila` deve responder "Nada
      esperando para ir à nuvem." (conferido em 29/12). Assim os saves (`.srm`) e o que mais foi
      criado no Acervo já estão na nuvem.
- [ ] **Arquivos ignorados (só locais).** Em 29/12 havia um:
      `Jogos\switch\roms\pokemon brilliant diamond\...(4.29 GB).nsp`, o `.nsp` descomprimido
      para o Eden. Ele se refaz a partir do `.nsz` que está na nuvem; não precisa de backup.
- [ ] **Pastas vazias criadas no PC.** `Jogos\switch 2\emuladores` e `Jogos\ps4\roms` estavam
      vazias e não existem na nuvem (pasta vazia só sobe com o primeiro arquivo). Recriar depois
      se fizer falta.
- [ ] **Opcional:** copiar `%APPDATA%\Acervo\config\config.toml` para fora do PC. Não tem segredo
      (os tokens ficam no Gerenciador de Credenciais e se perdem; é só entrar de novo nas contas),
      mas guarda a lista de contas, a pasta-base de cada uma, o limite do cache e os ignorados.

Não precisa desinstalar o app antes: a formatação leva tudo junto e a nuvem fica como está.

## 2. Depois de formatar: ambiente

1. **Git** e **GitHub CLI** (`winget install Git.Git GitHub.cli`), e `gh auth login`.
2. **Visual Studio Build Tools com C++** (o Rust no Windows precisa do linker MSVC):

   ```powershell
   winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --wait --norestart --nocache --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   ```

3. **Rust** pelo [rustup](https://rustup.rs) (toolchain stable MSVC, o padrão).
4. **Node 24** (`winget install OpenJS.NodeJS.LTS`, ou o instalador do site).
5. **Clonar e preparar:**

   ```powershell
   git clone https://github.com/guindani-davi/acervo.git
   ```

   ```powershell
   cd acervo; git switch claude/epic-feynman-icr459; npm ci
   ```

6. **Conferir:** `npm test` (testes Rust e da interface) e
   `cargo clippy --workspace --all-targets -- -D warnings`.
7. **Claude Code:** instalar o app do Claude, abrir a pasta do repositório na aba Code e pedir
   algo como "leia o docs/CONTINUAR.md e continue de onde paramos". O `CLAUDE.md` é lido sozinho.

Se um shell aberto antes da instalação não achar `cargo` ou `node`, abra outro (ou prefixe o
PATH como diz o `CLAUDE.md`).

## 3. Depois de formatar: o app

1. `npm run build` gera o instalador em `target\release\bundle\nsis\`. Instalar com dois cliques e
   responder **Sim** à pergunta do Defender (sem a exclusão, todo arquivo aberto é baixado
   inteiro).
2. Abrir o Acervo, entrar nas 4 contas (tela Contas) e conferir a pasta-base de cada uma
   (`Acervo/`). Se guardou o `config.toml`, dá para colocá-lo em `%APPDATA%\Acervo\config\` antes
   de abrir o app; ainda assim cada conta pede login de novo.
3. Esperar a primeira sincronização terminar (tela Início) antes de abrir a pasta no Explorer.
4. Emuladores:
   - **RetroArch:** escanear a pasta `%USERPROFILE%\Acervo\Jogos\retroarch\roms` pelo
     escaneamento manual (o automático lê os arquivos inteiros).
   - **Eden:** diretório de jogos `%USERPROFILE%\Acervo\Jogos\switch\roms`. O Eden estável não lê
     `.nsz`: descomprimir o jogo para `.nsp` ao lado do `.nsz` (o `.nsp` é ignorado pelo app e
     fica só local).

## 4. Onde o trabalho parou

Fases 0 a 5 do plano prontas. Depois delas veio a análise (`docs/ANALISE.md`), com seis etapas:

| Etapa | Estado | Commit |
|---|---|---|
| 1. Proteções pontuais (C2, A4, A1, A2, M8) | Feita, testada no Windows | `315043a`, `2729b10` |
| 2. Registro do estado sincronizado e hash (C1, A3, M7, C3) | Feita, testada no Windows e no OneDrive real | `a4c44ae` |
| 3. Decisões em `engine::plan` com testes de tabela; `writer.rs` dividido | Feita, testada no Windows | `d1fbcd9` |
| 4a. Estado por conta (A7) | Feita no código, **falta testar no Windows** | `8f41ed9` |
| Correções de 30–31/12 (renomear preso, conflito falso, log perdido) | Feitas no código, **falta testar no Windows** | |
| 4b. Identidade de pastas (A6, A5) | **Próxima** | |
| 4c. Uma varredura só (7.3, K3, K6) | Pendente | |
| 5. Interface: lista "precisa de você", apagados recentemente, conflitos | Pendente | |
| 6. Cenários de teste no Windows automatizados | Pendente | |

### Correções de 30–31/12

Vieram de dois relatórios de uso da skill `organizar-obra` dentro do Acervo (mover cada episódio
para `Season XX` e logo depois ler ou alterar o arquivo):

- **Renomear preso com `UNIQUE constraint failed: synced.path_key`:** um placeholder só na nuvem,
  lido no caminho novo antes de o renomear chegar à nuvem, grava a linha do download lá; o
  `move_synced` batia nela e a operação repetia para sempre. Agora a linha do destino fica e a do
  caminho antigo sai, e erro do índice numa operação vira problema na tela em vez de repetir.
- **"(conflito PC)" falso ao renomear e logo alterar:** renomear muda a data do item no OneDrive;
  com a linha sem `cTag` (as de download não têm), a data diferente parecia alteração na nuvem.
  `plan::cloud_changed` compara o hash antes da data.
- **Log perdido:** abrir o Acervo com ele já aberto trocava o `acervo.log` da instância que estava
  rodando. Agora só a primeira instância (trava em `acervo.lock`) mexe nos logs.
- **`acervo-cli verificar`:** operações com erro, item em mais de um caminho, registro com caminho
  diferente do índice e cópias "(conflito PC)". "Tudo em ordem." quando não há nada.

Testar no Windows, junto com a 4a, rodando `acervo-cli verificar` depois de cada um:

1. Mover uns 20 arquivos só na nuvem para uma pasta `Season 01` nova e ler o começo de cada um
   logo depois (`mkvmerge -J`): a fila termina sem erro.
2. Renomear e, 2 segundos depois, alterar com `mkvpropedit`, num arquivo fixado e num só na nuvem:
   um arquivo só, no nome novo e com o conteúdo novo, sem "(conflito PC)".
3. Conflito de verdade (alterar pelo site e no PC): continua gerando a cópia.
4. Abrir o Acervo de novo com ele aberto: o `acervo.log` continua crescendo.
5. Mover um arquivo só na nuvem e lê-lo inteiro logo depois. No relatório de 30/12 isso deu
   `Errno 22` no Python (que mostra assim os erros de arquivo de nuvem que não conhece) e o log
   se perdeu; se repetir, o log agora mostra o erro do Windows.

### Etapa 4

Desenho aprovado em 30/12, em três partes (cada uma com commit e teste no Windows). Decisões do
usuário: pasta `Acervo` sumida ou renomeada mantém os arquivos e avisa; conta na primeira
sincronização não esconde as outras do Explorer; arquivo só local numa pasta apagada na nuvem fica
parado e avisa (não recria a pasta).

- **4a, feita no código:** fase por conta no índice e geração por listagem (ver seção 7 da
  análise). Testar no Windows, depois de instalar o app (seção 3): (1) renomear a pasta `Acervo`
  de uma conta pelo site e conferir que os arquivos dela continuam na pasta, a tela Início mostra
  o nome novo, e ao voltar o nome tudo segue; (2) com a pasta renomeada, apagar no PC um arquivo
  dessa conta e conferir que nada sai da nuvem até ela voltar; (3) uma conta nova entrando não
  some com as outras do Explorer.
- **A6, identidade de pastas:** a tabela `synced` passa a ter linhas de pasta (`kind`). Mover ou
  renomear uma pasta com o app fechado vira um único mover na nuvem, em vez de mover arquivo por
  arquivo e deixar a pasta antiga vazia na nuvem.
- **A5:** arquivo só local dentro de uma pasta apagada ou renomeada na nuvem não pode recriar a
  pasta antiga; com a identidade da pasta, ele acompanha a pasta nova ou fica marcado.
- **Uma varredura só (7.3, K3, K6):** conectar → varrer o disco uma vez → decidir com
  `engine::plan` → executar. Hoje há três varreduras (`local::reconcile`, `adopt_unseen_moves`,
  `local_changes`) e `hides`/`tick_files` releem a tabela de operações a cada chamada.

Como nas etapas anteriores: propor o desenho ao usuário e esperar aprovação antes de mexer; cada
caso novo começa como um caso na tabela de `engine::plan`; testar no Windows numa pasta
`_teste-acervo` (apagada no fim) e, se mexer no Graph, rodar `acervo-cli teste-escrita`.

### Outros pontos abertos

- **Achados médios ainda abertos** (seção 5 da análise): M1 (sem desfazer no PC), M2 (copiar
  dentro do Acervo baixa e sobe de novo), M3 (pasta nova dividida entre contas por envios
  paralelos), M4 (sem verificação de integridade no download), M5 (arquivo travado durante o
  envio), M6 (mudar a lista de ignorados não reavalia nada).
- **Código:** K4 (sem teste automático do código do Windows), K5 (erros classificados por texto),
  K7 (concorrência sem dono claro), K8 (tempos fixos espalhados).
- **Casos de uso não cobertos:** seção 6 da análise.
- **Testes de aceitação da skill `organizar-obra`** (para a etapa 6), além dos da seção acima:
  trocar dois nomes passando por um temporário (`A→tmp`, `B→A`, `tmp→B`), mover uma pasta
  `.trickplay` com arquivos, remux (`mkvmerge` cria o novo e apaga o antigo), gravar poucos bytes
  no meio de um MKV de 500 MB só na nuvem, e fechar o app no meio de uma fila de renomear.
- **Log repetido:** "pasta criada na nuvem" aparece uma vez por thread de envio quando várias
  garantem a mesma pasta nova ao mesmo tempo (`create_folder` devolve a pasta existente; só o log
  repete).
- **Decisão do usuário pendente:** em 29/12 havia uma cópia de conflito em
  `Series\Demon Slayer - Kimetsu no Yaiba (2019)\...S01E03...pt-BR.forced (conflito PC).ass`.
  Escolher qual versão manter (a nuvem tem a outra com o nome original).
