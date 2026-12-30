# Análise do Acervo: fluxos, casos de borda e o que reestruturar

Revisão de 28/12/2026, feita sobre o código do commit `9500899` (fases 0 a 5 e a correção dos
movimentos sem aviso). Nada foi alterado no app para escrever este relatório. Onde um achado cita
código, o caminho aponta para o arquivo e a função.

## 1. Resumo

O núcleo funciona e já protege bem os casos mais comuns: tudo o que sai da nuvem vai para a lixeira
do OneDrive, exclusões em massa esperam confirmação, conflitos viram uma cópia "(conflito PC)" em
vez de sobrescrever, e a passada que aplica as mudanças da nuvem nunca apaga um arquivo que só
existe no PC.

O problema é de estrutura, e é ele que gerou os sustos da reta final. O app não guarda em lugar
nenhum **o que estava sincronizado da última vez** (qual caminho local correspondia a qual item da
nuvem, com qual versão). Cada parte reconstrói isso olhando o disco e o índice e decide com
heurísticas próprias: a data do arquivo igual à da nuvem quer dizer "não mudou", a raiz cheia de
nomes conhecidos quer dizer "a pasta é nossa", o identificador no placeholder fora do lugar quer
dizer "foi movido". Essas heurísticas acertam quase sempre, mas falham nos cantos, e foram sendo
acrescentadas uma a uma conforme os problemas apareciam.

Encontrei **2 caminhos em que é possível perder conteúdo** (raros, mas reais), **7 que deixam o PC
e a nuvem divergentes ou duplicam arquivos** e vários de organização de código. A recomendação
principal é introduzir um registro do estado sincronizado e transformar as decisões em uma etapa
pura e testável (seção 7). Isso resolve a maior parte dos achados de uma vez e encolhe o
`writer.rs`, que hoje tem 1.892 linhas e 4 testes.

| Gravidade | Quantos | O que significa |
|---|---|---|
| Crítico | 2 | Pode perder conteúdo que só existia no PC |
| Alto | 7 | PC e nuvem ficam diferentes, ou surgem duplicatas, sem o usuário saber |
| Médio | 8 | Comportamento estranho ou caro, sem perda |
| Código | 8 | Organização, testes e desempenho |

## 2. Como o app está montado hoje

```mermaid
flowchart LR
    subgraph Nuvem
        G[OneDrive das 4 contas]
    end
    subgraph App
        S[SyncService<br/>delta a cada 5 min]
        I[(Índice SQLite<br/>itens da nuvem + fila de operações)]
        B[LibraryBackend<br/>listar e baixar]
        R[reconcile<br/>nuvem → disco]
        W[WriteService<br/>disco → nuvem<br/>1 thread de operações + 2 de envio]
        C[CacheService<br/>limite e liberar]
    end
    subgraph Windows
        F[Cloud Files API<br/>pasta Acervo]
        P[Programas: Explorer,<br/>RetroArch, Jellyfin...]
    end
    G -- delta --> S --> I
    I --> B --> F
    I --> R --> F
    F -- avisos: mudou, apagar, renomear --> W
    W -- envio, mover, apagar --> G
    W --> I
    C --> F
    P <--> F
    F -- pedir pasta / pedir trecho --> B
    B -- trecho --> G
```

**Onde mora a verdade de cada coisa:**

| Informação | Onde fica | Observação |
|---|---|---|
| O que existe na nuvem | Índice (`items`), atualizado pelo delta | Caminhos recalculados no fim de cada delta |
| A que item da nuvem um arquivo local corresponde | Blob do placeholder (`acervo-f2:conta\0item\0data`) | Arquivos comuns não têm; pastas têm só `acervo-d1`, sem item |
| Se o arquivo local mudou | Marca "sincronizado" do Windows, mais a heurística `untouched` (data local igual à da nuvem) | Não há hash nem registro da versão local |
| O que falta fazer na nuvem | Tabela `write_ops` (renomear/apagar) e mapa `dirty` na memória (envios) | Envios pendentes não são gravados: a varredura ao abrir os redescobre |
| Onde o app estava montado | `meta.mount_path` no índice | Usado para aceitar a pasta de volta depois de desinstalar |

**Threads:** o delta roda no runtime assíncrono; a passada nuvem → disco roda numa thread por vez
(`RefreshMount`); a escrita tem 3 threads; o cache tem a dele; o Windows chama os callbacks em
threads próprias. Todas leem e escrevem o mesmo índice e o mesmo disco sem uma ordem comum.

## 3. Fluxos principais

### 3.1 Abrir o app (ordem real hoje)

```mermaid
sequenceDiagram
    participant App
    participant Mount as Pasta (cfapi)
    participant Rec as reconcile (nuvem→disco)
    participant W as Escrita
    participant S as Delta
    App->>Mount: registrar/conectar (aceita pasta "que já foi nossa")
    App->>Rec: aplicar mudanças da nuvem com o índice do disco
    Note over Rec: remove placeholders sincronizados<br/>que o índice não espera no lugar
    App->>W: start
    W->>W: religar pastas e arquivos (pós-desinstalação)
    W->>W: adotar movimentos sem aviso
    W->>W: varrer disco atrás de novos/alterados
    App->>S: delta de todas as contas (em paralelo)
    S-->>Rec: índice mudou → nova passada + reativar pastas
```

O passo 2 roda **antes** de a escrita adotar os movimentos sem aviso. Ver achado A1.

### 3.2 Um programa lê um arquivo que está só na nuvem

```mermaid
sequenceDiagram
    participant P as Programa
    participant Win as Windows
    participant M as mount::windows
    participant B as Backend
    participant OD as OneDrive
    P->>Win: ler 4 KB
    Win->>M: fetch_data(trecho necessário)
    M->>M: read-ahead (4→64 MB) ou trecho em andamento (inflight)
    M->>B: read(trecho)
    B->>OD: link de download (cache 30 min)
    B->>OD: GET Range (acima de 64 MB: 4 conexões de 16 MB)
    OD-->>B: bytes
    B-->>M: bytes em ordem
    M-->>Win: write_at alinhado em 4 KB
    Win-->>P: leitura liberada (progressiva)
```

Sem pontos de perda: só lê. Riscos de desempenho na seção 5.

### 3.3 Criar ou alterar um arquivo

```mermaid
sequenceDiagram
    participant P as Programa
    participant Win as Windows
    participant W as Escrita (envio)
    participant OD as OneDrive
    participant I as Índice
    P->>Win: grava arquivo
    Win->>W: "mudou" (observador)
    W->>W: espera 5 s sem mudança
    alt arquivo comum
        W->>W: igual a um item do índice (tamanho + data)? → religa
        W->>OD: escolher conta, criar pastas, enviar (40 MB por bloco)
        OD-->>W: item
        W->>I: place(item)
        W->>Win: converter em placeholder sincronizado
    else placeholder alterado
        W->>W: movido sem aviso? → vira renomear
        W->>OD: ler item (versão atual)
        alt data local = data do blob e nuvem igual
            W->>Win: só marcar sincronizado
        else nuvem mudou desde o download
            W->>OD: enviar como "nome (conflito PC)"
        else
            W->>OD: substituir (If-Match)
        end
    end
```

### 3.4 Renomear, mover ou apagar com o app aberto

```mermaid
sequenceDiagram
    participant U as Explorer
    participant Win as Windows
    participant W as Escrita (operações)
    participant I as Índice
    participant OD as OneDrive
    U->>Win: renomear/apagar placeholder
    Win->>W: callback (pede permissão)
    W->>I: grava operação (write_ops)
    W-->>Win: ok
    Win->>U: feito no disco
    Note over W: 3 s depois
    W->>W: exclusões novas? procurar movimentos sem aviso
    W->>W: mais de 50 arquivos ou 5 GB? → retém, pede confirmação
    W->>Win: conferir disco (destino existe, origem sumiu)
    alt renomear
        W->>OD: PATCH nome/pai (mesma conta)
        W->>I: place / rebuild paths
    else apagar
        W->>I: item ainda conhecido?
        W->>OD: DELETE (lixeira do OneDrive)
    end
```

### 3.5 Mudança feita na nuvem (site, outro PC)

```mermaid
sequenceDiagram
    participant OD as OneDrive
    participant S as Delta
    participant I as Índice
    participant R as reconcile
    participant Win as Windows
    S->>OD: delta (a cada 5 min)
    OD-->>S: itens novos, alterados, apagados
    S->>I: apply + rebuild_paths
    S-->>R: índice mudou
    R->>Win: por pasta já aberta (só placeholders, só pastas placeholder)
    Note over R: sincronizado e sumiu → apaga do disco<br/>sincronizado e mudou → troca e libera<br/>não sincronizado → não toca
    R->>Win: reativar pastas (o Windows pede o conteúdo de novo)
```

### 3.6 Mover com o app fechado (correção de 28/12)

```mermaid
sequenceDiagram
    participant U as Explorer
    participant Win as Windows
    participant W as Escrita
    participant OD as OneDrive
    Note over U,Win: app fechado: sem callbacks
    U->>Win: move A/jogo.zip → B/jogo.zip
    Note over W: ao abrir
    W->>W: placeholder em B aponta para item que o índice tem em A
    W->>Win: apagar duplicado em A (se o Windows recriou)
    W->>W: descartar exclusões do mesmo item
    W->>OD: mover item para B (criando B na conta, se preciso)
```

## 4. Matriz de casos

Cada linha é o que acontece hoje. "Risco" aponta para os achados da seção 5.

### 4.1 No PC, com o app aberto

| Ação | Resultado | Risco |
|---|---|---|
| Criar arquivo | Sobe, vira placeholder sincronizado | — (A3 corrigido na etapa 2) |
| Criar pasta vazia | Nada; sobe com o primeiro arquivo | — |
| Alterar arquivo baixado | Substitui na nuvem ou "(conflito PC)"; salvar trocando o arquivo inteiro também substitui (etapa 2) | — (C1 corrigido na etapa 2) |
| Alterar arquivo enquanto ele sobe | Detecta no fim e sobe de novo | M5 programa pode não conseguir gravar durante o envio |
| Renomear/mover arquivo ou pasta | Renomeia/move na nuvem, mesma conta | A2 se a nuvem recusar (nome já existe) |
| Mover entre pastas de contas diferentes | O item fica na conta dele; a pasta de destino é criada nessa conta | Estrutura duplicada entre contas (esperado) |
| Renomear só maiúsculas | Funciona | — |
| Apagar arquivo/pasta | Lixeira do OneDrive; mais de 50 ou 5 GB pedem confirmação | — |
| Restaurar da Lixeira do Windows | Recusado | M1 (sem desfazer local) |
| Copiar arquivo de nuvem dentro do Acervo | Baixa tudo e sobe de novo como arquivo novo | M2 |
| Trazer arquivo de fora | Sobe como novo | — |
| Mover para fora | Recusado | — |
| Extrair/gerar arquivo grande (7-Zip) | Espera 5 s sem mudança; enquanto o programa escreve, não abre | — |
| Fixar / liberar | Baixa tudo / libera; nada na nuvem | C2 (liberar sem guarda própria) |
| Arquivo ignorado (`*.nsp`) | Só local, para sempre | M6 (mudar a lista não reavalia) |

### 4.2 No PC, com o app fechado ou desconectado

| Ação | Resultado | Risco |
|---|---|---|
| Criar/alterar | Varredura ao abrir sobe tudo | Igual ao app aberto |
| Mover/renomear arquivo | Adotado ao abrir e movido na nuvem | A1 (a passada da nuvem roda antes e pode desfazer) |
| Mover/renomear pasta | Cada arquivo é movido; a pasta antiga fica vazia na nuvem | A6 |
| Apagar | A nuvem não sabe; o arquivo volta quando a pasta for reativada | Esperado, mas confunde |
| Desinstalar | Pasta desfeita; o que estava só na nuvem some do disco; baixados viram comuns | — |
| Reinstalar | Pasta aceita de volta; pastas e arquivos com o mesmo hash religados | — |

### 4.3 Na nuvem

| Ação | Resultado no PC | Risco |
|---|---|---|
| Criar | Aparece após o delta (até 5 min) | — |
| Alterar | Troca o placeholder se estava sincronizado; se não, conflito ao subir | — |
| Apagar arquivo | Sai do disco se sincronizado | — |
| Apagar pasta com arquivo só local dentro | A pasta fica com o arquivo local | A5 (ele volta a subir e recria a pasta) |
| Renomear/mover pasta com arquivo só local dentro | O antigo fica só com o arquivo local; o novo aparece | A5 |
| Mover para fora do Acervo | Some do índice (delta de pasta) | A4 se a conta usa delta do OneDrive inteiro |
| Renomear a pasta `Acervo` da conta | A conta inteira sai do índice e dos placeholders | A7 |
| Ressincronização forçada pelo OneDrive | Índice da conta zerado e reconstruído | A7 |

## 5. Achados

### Críticos (pode perder conteúdo)

**C1. A heurística `untouched` pode marcar como sincronizado um arquivo que mudou.** _(Corrigido na
etapa 2: com o conteúdo inteiro no disco, só marca com o hash igual ao da nuvem.)_
`writer::untouched` considera um placeholder "não alterado" quando a data local é igual à data da
nuvem guardada no blob. `upload_changed` então só marca como sincronizado, sem enviar, se o tamanho
também bate (`writer.rs`, `upload_changed`); `apply_rename` faz o mesmo depois de um renomear.
- **Cenário:** um programa grava o arquivo e preserva a data e o tamanho. Ferramentas de cópia ou
  sincronização fazem isso, e alguns emuladores gravam saves de tamanho fixo.
- **Efeito:** a alteração nunca sobe. Depois, como o arquivo está "sincronizado", o limite do cache
  pode liberá-lo, ou a passada da nuvem pode trocá-lo pela versão da nuvem. A alteração local some.
- **Correção:** guardar a versão sincronizada (hash `quickXorHash`, que o OneDrive devolve, ou
  pelo menos tamanho + data + eTag) e comparar o conteúdo antes de marcar como sincronizado.

**C2. Liberar espaço não confere se o arquivo está sincronizado.** _(Corrigido na etapa 1.)_
`local::cached_files` lista todo placeholder com conteúdo no disco, inclusive os alterados no PC e
ainda não enviados, e `CacheService::enforce`/`free_all` chamam `dehydrate` neles.
- **Hoje** quem impede a perda é o Windows: a documentação diz que liberar um placeholder fora de
  sincronia falha. O app não tem guarda própria.
- **Correção:** filtrar `in_sync` em `cached_files` e no `free`, para não depender só do Windows.

### Altos (divergência ou duplicata sem o usuário saber)

**A1. Na abertura, a passada nuvem → disco roda antes de adotar os movimentos sem aviso.** _(Corrigido na etapa 1.)_
`Engine::start_mount` chama `apply_cloud_changes` e só depois `writer.start`, que é onde
`adopt_unseen_moves` roda. Um arquivo movido com o app fechado para dentro de uma pasta que já é do
Acervo, e que o Windows manteve como sincronizado, é apagado do disco por não estar onde o índice
espera. O movimento se perde e o arquivo volta no lugar antigo. Sem perda de conteúdo (está na
nuvem), mas a intenção do usuário some. No caso do PS2 isso não aconteceu porque `roms` era uma
pasta comum, e a passada não entra em pastas comuns.

**A2. Renomear que a nuvem recusa é descartado.** _(Corrigido na etapa 1: fica na fila tentando de novo.)_
Em `tick_ops`, `Conflict` e `Permanent` encerram a operação (`finish_op`) e só mostram um problema.
Se o nome já existe na nuvem e o índice ainda não sabia, o PC fica com o nome novo e a nuvem com o
antigo. Na próxima procura por movimentos sem aviso a operação é recriada e falha de novo; enquanto
isso, o nome antigo volta a aparecer no PC quando a pasta for reativada.

**A3. Uma falha entre o envio e a conversão gera duplicata "(conflito PC)".** _(Corrigido na etapa
2: o registro é gravado antes de converter, e religar compara o hash.)_
Em `finish_upload`, o item é registrado no índice e só depois o arquivo é convertido em placeholder.
Se a conversão falhar (arquivo aberto por outro programa, app fechado nessa hora), o arquivo segue
comum. Na próxima vez `reclaim_file` não o reconhece (a data na nuvem é a do envio, não a do
arquivo), `upload_new` recebe 409 e sobe tudo de novo como "(conflito PC)".

**A4. `Index::item` dá erro para itens fora da pasta-base.** _(Corrigido na etapa 1.)_
`IndexedItem::path` é `String`, mas a coluna `path` é `NULL` para itens fora do Acervo, o que
acontece nas contas que usam o delta do OneDrive inteiro (quando a conta recusa delta de pasta). A
leitura falha. Com isso a proteção "não apagar item que o índice não conhece" vira erro, e a
operação fica tentando de novo para sempre. A procura por movimentos também falha para esse item.

**A5. Arquivo só local dentro de pasta apagada ou renomeada na nuvem recria a pasta antiga.**
A passada da nuvem mantém a pasta antiga por causa do arquivo local (`remove_tree`). Se esse arquivo
ainda não subiu (um `.srm` novo, por exemplo), a escrita o envia para o caminho antigo, e
`ensure_folders` recria a pasta antiga na nuvem. O resultado é uma estrutura duplicada, com o save
separado do jogo.

**A6. Pastas não têm identidade.**
O blob das pastas é só `acervo-d1`. Uma pasta movida com o app fechado é tratada arquivo por
arquivo: cada um é movido na nuvem, a pasta nova é criada e a antiga fica vazia lá. Pastas vazias
movidas com o app fechado não são detectadas.

**A7. Zerar o índice de uma conta apaga os placeholders dela do disco.**
`reset_account` (ressincronização pedida pelo OneDrive, ou pasta-base recriada) e `remove_account`
(pasta `Acervo` renomeada ou apagada na conta) esvaziam o índice da conta. Qualquer passada da nuvem
nesse intervalo, por exemplo disparada pelo delta de outra conta, apaga do disco todos os
placeholders sincronizados dela, inclusive os fixados (que serão baixados de novo). Enquanto o
índice se refaz, a listagem devolve pastas incompletas que o Windows guarda, e exclusões feitas
nesse meio tempo terminam como "nada a apagar", de modo que o arquivo volta depois.
_(Corrigido na etapa 4a, seção 7.)_

### Médios

**M1. Não existe desfazer no PC.** Restaurar da Lixeira do Windows é recusado; recuperar só pelo
site do OneDrive. Uma tela "Apagados recentemente" com restaurar resolveria.

**M2. Copiar dentro do Acervo baixa e sobe o arquivo inteiro.** O Graph tem cópia do lado do
servidor (`/copy`); daria para reconhecer a cópia (mesmo hash que um item da mesma conta) e copiar
na nuvem.

**M3. Duas threads de envio podem dividir uma pasta nova entre contas.** `place` escolhe a conta
olhando a pasta mais funda que já existe; dois arquivos da mesma pasta nova, escolhidos ao mesmo
tempo antes de a pasta existir, podem ir para contas diferentes se o espaço livre mudar no meio.

**M4. Sem verificação de integridade.** O download confere só o tamanho; o envio, só a resposta
final. O OneDrive fornece `quickXorHash` e `sha1Hash` e o app não os usa.

**M5. Arquivo travado durante o envio.** `open_stable` abre só com leitura compartilhada; um
programa que queira gravar no arquivo enquanto ele sobe recebe erro. Com a subida lenta, um arquivo
de vários GB fica travado por muito tempo.

**M6. Mudar a lista de ignorados não reavalia nada.** O que já subiu continua na nuvem; o que
deixou de ser ignorado só sobe na próxima abertura ou se mudar.

**M7. Datas originais se perdem.** _(Corrigido na etapa 2: o envio grava a data do computador, que
passa a ser a data do item na nuvem.)_ O envio não manda `fileSystemInfo.lastModifiedDateTime`; o
arquivo convertido passa a ter a data do envio. Também é por isso que `reclaim_file` não reconhece
arquivos depois de A3.

**M8. Arquivos pequenos esperam atrás de envios grandes.** _(Corrigido em 28/12: três threads de
envio, no máximo duas com arquivos acima de 64 MB, e os pequenos passam na frente.)_ As duas threads de envio pegam o que
estiver pronto há mais tempo; com dois arquivos de vários GB subindo, um `.srm` novo ou um arquivo
de teste de poucos bytes espera horas. Achado ao testar a etapa 1. Correção: reservar uma das
threads para arquivos pequenos (até algumas dezenas de MB), ou ordenar a fila por tamanho.

**C3. Salvar trocando o arquivo inteiro virava "(conflito PC)" ou se perdia.** _(Achado e corrigido
nos testes da etapa 2.)_ Programas que salvam criando o arquivo de novo (`CREATE_ALWAYS`, como o
`WriteAllText` do .NET e provavelmente emuladores salvando `.srm`) deixam um arquivo comum no lugar
do placeholder. O app tratava isso como arquivo novo: com data e tamanho iguais aos da nuvem,
religava sem enviar (o conteúdo novo ficava só no PC, marcado como sincronizado); com tamanho
diferente, subia como "(conflito PC)". Agora, religar exige o hash igual, e um arquivo comum no
caminho de um item que estava sincronizado (linha no registro, nuvem sem mudança desde então) vira
placeholder "alterado" e sobe como alteração do mesmo item.

**Menor** _(corrigido na etapa 1)_: o log escrevia "apagado na nuvem" mesmo quando a exclusão foi pulada por "não está mais no
acervo".

### Código

**K1. `writer.rs` concentra coisas demais.** _(Resolvido na etapa 3: as decisões estão em
`engine::plan`, com testes de tabela, e a escrita virou a pasta `writer/` com `mod.rs`, `files.rs`,
`ops.rs`, `upload.rs` e `failure.rs`.)_ Eram 1.892 linhas com fila, threads, protocolo de envio,
política de conflito, renomear/apagar, religar depois da desinstalação, adoção de movimentos, trava
de exclusão em massa e estado para a interface. Tem 4 testes, nenhum sobre as decisões que mexem na
nuvem, porque elas chamam `MountHandle` e o Graph diretamente.

**K2. Falta o registro do estado sincronizado.** É a causa de C1, A1, A3, A5 e A6. Hoje a "base"
está espalhada no blob, na marca do Windows e no índice, e cada parte decide com uma heurística
diferente (`untouched`, `same_item`, `was_ours`, `hides`, `protects`, `reclaim_file`, `adopt_move`).

**K3. Três reconciliadores com regras diferentes.** `local::reconcile` (nuvem → disco) não entra em
pastas comuns; `adopt_unseen_moves` e `local_changes` entram; `cached_files` só entra em pastas
placeholder. Cada um percorre o disco por conta própria e em momentos diferentes. _(Etapa 3: as
regras de cada item passaram a ser as mesmas funções de `engine::plan`; as varreduras continuam
separadas e ficam para a etapa 4.)_

**K4. O código do Windows não tem teste automático.** `mount::windows` e `mount::local` (mais de
1.100 linhas) só foram testados à mão; o que se aprendeu está nas "armadilhas" do `CLAUDE.md`.

**K5. Erros classificados por texto.** Por exemplo `NOT_A_CLOUD_FILE` comparando a mensagem do
erro, e `Failure` montada a partir de `GraphError` por faixa de status.

**K6. Desempenho em pastas grandes.** `LibraryBackend::list` chama `writer.hides` para cada item, e
`hides` lê a tabela de operações inteira a cada chamada. `tick_files` também lê todas as operações
a cada volta, e a procura por movimentos percorre o disco inteiro a cada mudança na lista de
exclusões (80 exclusões chegando uma a uma são 80 varreduras).

**K7. Concorrência sem um dono claro.** Callbacks do Windows, 3 threads da escrita, a passada da
nuvem, o cache e o delta mexem no mesmo disco e índice. As regras para não pisar uma na outra
(`uploading`, `hides`, `protects`, renomear antes de apagar) estão espalhadas e só cobrem os pares
já vistos.

**K8. Tempos fixos espalhados.** `SETTLE` de 5 s, `OP_SETTLE_SECS` de 3 s, o TTL do link, o
intervalo de 1 s da escrita; nenhum é configurável nem testado em conjunto.

## 6. Casos de uso ainda não cobertos

1. Desfazer uma exclusão pelo PC (M1).
2. Ver e resolver conflitos e duplicatas "(conflito PC)" pela interface.
3. Mover um item de uma conta para outra (rebalancear espaço).
4. Escolher por arquivo ou pasta o que fica só local, além da lista de ignorados.
5. Verificar a integridade de um arquivo (hash) ou de uma pasta inteira.
6. Ver o histórico do que o app fez na nuvem (hoje só no log, que se perde depois de duas aberturas).
7. Trocar a pasta do Acervo de lugar com arquivos locais dentro.
8. Remover uma conta com operações pendentes para ela (hoje elas ficam tentando).
9. Usar o mesmo acervo em dois PCs (funciona por acidente, sem cuidado com conflitos simultâneos).

## 7. Proposta de reestruturação

### 7.1 Registro do estado sincronizado

Uma tabela nova no índice, uma linha por item que o app sabe estar igual nos dois lados:

| Coluna | Para quê |
|---|---|
| `path` (local) | Onde o item estava no PC da última vez |
| `account_id`, `item_id` | Qual item da nuvem |
| `etag` / `ctag` | Versão da nuvem naquele momento |
| `size`, `local_mtime`, `hash` | Versão local naquele momento |
| `kind` | Arquivo ou pasta (pastas passam a ter identidade) |

Com isso cada decisão vira uma comparação de três vias, que é como os clientes de sincronização
fazem:

| Local × base | Nuvem × base | Decisão |
|---|---|---|
| igual | igual | nada |
| mudou | igual | enviar |
| igual | mudou | baixar/trocar |
| mudou | mudou | conflito |
| sumiu | igual | apagar na nuvem (com as travas) |
| igual | sumiu | apagar no PC |
| em outro caminho com o mesmo item | igual | mover na nuvem |
| igual | em outro caminho | mover no PC |

Isso resolve C1 (compara hash), A1 (a decisão olha local e nuvem juntos, numa ordem só), A3 e M7
(religar por hash, não por data), A5 (o arquivo local tem pasta-base registrada) e A6 (pastas com
identidade).

### 7.2 Separar decidir de executar

- **Planejador puro:** recebe o disco (lista de itens), o índice e o registro e devolve uma lista
  de ações (`Enviar`, `Mover`, `Apagar`, `Conflito`, `Liberar`, `Religar`). Sem rede, sem disco:
  testável com tabelas que cobrem cada linha da matriz da seção 4.
- **Executor:** aplica as ações com as travas (exclusão em massa, item conhecido, caminho em uso)
  e atualiza o registro só depois que a nuvem confirmou.
- O `writer.rs` vira três módulos menores: fila e threads, protocolo de envio, e o executor.

### 7.3 Uma ordem só para abrir e para cada passada

Conectar a pasta → varrer o disco uma vez → planejar contra índice e registro → executar. A passada
nuvem → disco e a escrita deixam de ser processos independentes e passam a ser duas saídas do mesmo
plano.

### 7.4 Estado por conta

Cada conta passa a ter um estado (pronta, sincronizando pela primeira vez, ressincronizando, sem
pasta-base). Listagem, passada da nuvem e escrita ignoram contas que não estão prontas, em vez de
tratar um índice vazio como "a nuvem apagou tudo" (A7).

### 7.5 Política explícita para o que não deu certo

Nenhuma operação é descartada em silêncio. O que a nuvem recusar vai para uma lista "precisa de
você" na interface, com as opções (renomear, manter os dois, desfazer). Isso cobre A2 e os casos
"nada a apagar".

### 7.6 Guardas antes de tocar dados

- Liberar espaço só se sincronizado (C2).
- Marcar como sincronizado só com hash igual (C1).
- Apagar na nuvem só item conhecido e com caminho (A4).
- Nenhuma exclusão local de placeholder sem o item estar na nuvem.

## 8. Ordem sugerida

1. **Correções pontuais, sem reestruturar** _(feita em 28/12)_: guarda `in_sync` no cache (C2),
   itens sem caminho contam como desconhecidos (A4), adoção de movimentos antes da passada da nuvem
   na abertura (A1), renomear recusado fica na fila (A2), texto do log. A1 testado no Windows movendo
   um arquivo com o app fechado. M8 (arquivos pequenos atrás de envios grandes), achado nos
   testes, também foi corrigido.
2. **Registro do estado sincronizado** e hash local _(feita em 29/12)_: tabela `synced` no índice,
   gravada em cada envio (antes de converter), no primeiro download de cada versão, ao religar e ao
   conferir um renomear; acompanha renomear e apagar. `quickXorHash` calculado no computador
   (`engine::hash`, conferido contra o OneDrive real no `acervo-cli teste-escrita`); conflito pela
   `cTag`, que não muda ao renomear, mover ou gravar a data; data do computador no envio. Ler um
   placeholder para o hash nunca baixa nada (`mount::LocalOnlyFile`). Corrigiu C1, A3, M7 e C3
   (achado nos testes). A5 depende da identidade de pastas e fica para a etapa 4. Testado no
   Windows: alterar com a mesma data e tamanho (gravando no lugar e trocando o arquivo inteiro),
   salvar com tamanho novo (arquivo enviado e arquivo vindo da nuvem), renomear sem reenviar e
   religar depois de o app parar.
3. **Planejador puro com testes de tabela** _(feita em 29/12)_: `engine::plan` tem as decisões de
   arquivo novo ou alterado, movimento sem aviso, fila de renomear/apagar (ordem, trava de
   exclusão em massa, o que fazer com cada falha), renomear e apagar conferindo o disco, e a passada
   da nuvem para o disco. Nada lá fala com a rede ou mexe no disco; o hash entra como uma função
   chamada só quando a decisão precisa. Os testes seguem as linhas da matriz da seção 4 (18 testes,
   cerca de 100 casos). O `writer.rs` virou `writer/` (fila e threads, arquivos, operações, envio,
   falhas), e `engine::local` usa as mesmas decisões. O comportamento não mudou: repetidos no
   Windows criar, alterar com a mesma data e tamanho (no lugar e trocando o arquivo inteiro),
   renomear sem reenviar, apagar, mover com o app fechado e religar depois de o app parar, e o
   `acervo-cli teste-escrita` no OneDrive real. Uma passada só para tudo (seção 7.3) fica para a
   etapa 4.
4. **Estado por conta** (A7) e **identidade de pastas** (A6), em três partes:
   - **4a, estado por conta** _(feita no código em 30/12, falta testar no Windows)_: cada conta
     tem uma fase no índice (`sync_state.phase`: primeira listagem, pronta, ressincronizando, sem
     pasta-base). Ressincronizar não esvazia mais o índice: cada item visto leva a geração da
     listagem (`items.seen`) e o que não foi visto só sai quando a listagem termina. Pasta-base
     sumida ou renomeada deixa os itens como estão e diz para onde a pasta foi. A listagem deixa de
     fora só a conta na primeira listagem (as outras aparecem); a passada da nuvem não apaga nem
     troca nada de conta que não está pronta (`plan::AccountGate`); renomear, apagar e alterar
     esperam a conta (`Failure::Waiting`, sem virar problema), e arquivo novo espera quando a
     pasta dele está mais completa numa conta parada (`plan::new_file_gate`).
   - **4b, identidade de pastas** (A6, A5): pendente.
   - **4c, uma varredura só** (7.3, K3, K6): pendente.
5. **Interface:** lista "precisa de você", apagados recentemente, conflitos.
6. **Testes no Windows:** um conjunto de cenários reais (mover com o app fechado, desinstalar e
   reinstalar, conflitos) que rode numa pasta de teste e numa conta de teste, para não depender de
   testes à mão.
