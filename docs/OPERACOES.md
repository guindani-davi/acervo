# Operações na pasta Acervo: o que acontece em cada caso

Descrição do que o código faz hoje (28/12/2026, depois da correção dos movimentos sem aviso), não do que a documentação da
Microsoft promete. Os nomes entre crases apontam para o código.

## Como as peças conversam

- **O índice** (`index.sqlite3`) é a cópia local da lista de arquivos das 4 contas. Ele só muda por
  dois caminhos: a sincronização com a nuvem (delta, a cada 5 min ou "Sincronizar agora") e o que a
  própria escrita do app faz na nuvem.
- **A pasta no Explorer** é montada a partir do índice. O Windows pede o conteúdo de cada pasta uma
  vez; depois de cada sincronização o app reativa as pastas já abertas para o Windows perguntar de
  novo (`mount::windows::refresh`).
- **A escrita** (`engine::writer`) tem duas filas, cada uma com as suas threads:
  - a fila de **arquivos** (criados ou alterados no PC), vinda do que o Windows avisa que mudou e de
    uma varredura do disco ao abrir o app. Até três arquivos sobem ao mesmo tempo, no máximo dois
    deles acima de 64 MB: arquivos pequenos (saves, por exemplo) passam na frente e nunca esperam
    um jogo de vários GB terminar;
  - a fila de **operações** (renomear/mover e apagar), gravada no índice no momento em que o Windows
    pergunta "posso?" ao app. Ela tem uma thread só para ela e não espera os envios, a não ser que
    a operação envolva um arquivo que está subindo naquele momento.
- **O Windows só avisa o app enquanto o app está aberto e conectado à pasta.** Com o app fechado, o
  Windows deixa renomear, mover e apagar placeholders sem perguntar. Ao abrir (e antes de apagar
  qualquer coisa na nuvem), o app procura no disco arquivos de nuvem fora do lugar que o índice
  conhece e trata isso como um mover (ver abaixo).

## Do PC para a nuvem (app aberto)

| Você faz | O que acontece |
|---|---|
| Cria um arquivo | Depois de 5 s parado, sobe para a conta que já tem a pasta dele (entre essas, a de mais espaço livre, guardando 1 GB). Arquivos acima de 4 MB sobem em blocos de 40 MiB; um envio interrompido continua de onde parou. No fim vira arquivo de nuvem sincronizado (ícone verde) |
| Cria uma pasta vazia | Nada sobe. A pasta é criada na nuvem junto com o primeiro arquivo que entrar nela |
| Cria algo na lista de ignorados (`*.nsp`, temporários) | Fica só no PC, para sempre |
| Altera um arquivo que veio da nuvem | Só sobe se estiver inteiro no PC. Se a nuvem não mudou desde a última sincronização (o app compara a versão do conteúdo, `cTag`, guardada no registro), substitui o mesmo item (a versão anterior fica no histórico do OneDrive). Se mudou dos dois lados, a versão do PC sobe como "nome (conflito PC).ext" e nada é sobrescrito. Vale também para programas que salvam criando o arquivo de novo (o Windows troca o arquivo de nuvem por um comum): o app reconhece o item pelo registro e envia como alteração. Data e tamanho iguais não bastam para "não mudou": com o arquivo inteiro no PC, o app compara o hash do conteúdo com o da nuvem. A nuvem fica com a data do arquivo no PC, não a do envio |
| Renomeia ou move dentro do Acervo | O Windows pergunta ao app, que anota e deixa fazer. Na vez da operação, o app confere que o destino existe e a origem sumiu e só então renomeia/move na nuvem, na mesma conta (cria as pastas de destino nessa conta se faltarem). Nada é reenviado. O Windows tira a marca de sincronizado ao renomear; o app a devolve depois de conferir o hash (num arquivo baixado só em parte, sem ler nada da rede) |
| Renomeia ou move e logo em seguida lê ou altera o arquivo (antes de o renomear chegar à nuvem) | Funciona como renomear e depois alterar. Ler um arquivo só na nuvem no lugar novo baixa normalmente. A alteração sobe como alteração do mesmo item, no nome novo: renomear muda a data do item na nuvem, mas não o conteúdo, e o app compara a versão do conteúdo (`cTag`) ou o hash, nunca só a data, antes de concluir que a nuvem também mudou |
| Renomeia para um nome que outra conta já usa | Recusado ("já existe ... no acervo") |
| Renomeia para um nome que a nuvem já tem e o índice ainda não sabia | O PC fica com o nome novo e a operação continua na fila, tentando de novo, com o aviso na Atividade. Renomear de novo no PC resolve |
| Renomeia para um nome ignorado | Recusado |
| Move para fora do Acervo | Recusado ("copie e depois apague") |
| Copia um arquivo de nuvem para outra pasta do Acervo | O Explorer lê o arquivo inteiro (baixa tudo) e a cópia é um arquivo comum novo, que sobe como arquivo novo: o OneDrive passa a ter os dois, ocupando o dobro |
| Traz um arquivo de fora para dentro (copiar ou mover) | É um arquivo novo: sobe |
| Apaga (Delete, Shift+Delete ou Lixeira) | O app anota e deixa apagar. Na vez da operação, confere que sumiu mesmo, que o mesmo item não está em outro lugar do disco (movido sem aviso) e que o índice ainda o conhece, e só então apaga na nuvem, que manda para a lixeira do OneDrive (30 dias). Apagar uma pasta é uma chamada só e espera os renomear pendentes, para o que foi movido para fora dela sair antes |
| Apaga muito de uma vez (mais de 50 arquivos ou 5 GB) | Nada sai da nuvem: a tela Início mostra "Exclusões aguardando confirmação" com "Restaurar" e "Apagar na nuvem" (ou `acervo-cli fila confirmar/restaurar`) |
| Restaura da Lixeira do Windows algo que era do Acervo | Recusado. Para recuperar, use a lixeira do OneDrive |
| Fixa ou libera | Fixar baixa o arquivo inteiro e o tira do limite do cache; liberar apaga a cópia local. Nada muda na nuvem |

## Do PC para a nuvem com o app fechado

| Você faz | O que acontece |
|---|---|
| Cria ou altera arquivos | Ao abrir, a varredura encontra e sobe tudo (o mesmo que com o app aberto) |
| Troca um arquivo de nuvem por uma cópia comum (ou o app parou logo depois de um envio) | Ao abrir, se o conteúdo for igual ao da nuvem (hash), o arquivo é religado ao item, sem reenviar. Se for diferente e o item estava sincronizado, sobe como alteração |
| Apaga um arquivo de nuvem | A nuvem não fica sabendo. Na próxima vez que a pasta for reativada, o arquivo volta a aparecer (vindo do índice) |
| Renomeia ou move um arquivo de nuvem | Ao abrir, o app acha o arquivo fora do lugar (o placeholder guarda a identidade do item da nuvem) e anota um mover na nuvem, do caminho antigo para o novo. Se o Windows tiver recriado o arquivo no lugar antigo a partir do índice, esse duplicado é tirado, e exclusões pendentes do mesmo item são descartadas. Não acontece quando o lugar novo já é de outro item da nuvem, ou quando o lugar antigo tem outro arquivo (fica no log) |
| Renomeia ou move uma pasta inteira | Cada arquivo dentro dela é movido na nuvem para a pasta nova (criada na mesma conta). A pasta antiga fica vazia na nuvem até ser apagada |

O mesmo vale para qualquer momento em que o app não está conectado: durante uma atualização, entre
fechar e abrir de novo, ou se a pasta não conectou.

## Da nuvem para o PC

| Acontece na nuvem | O que acontece no PC |
|---|---|
| Arquivo ou pasta novos | Aparecem depois da próxima sincronização (até 5 min), ao abrir ou reabrir a pasta |
| Arquivo apagado | Sai do disco na passada que aplica as mudanças, se o placeholder estiver sincronizado. Alterado no PC e ainda não enviado, fica |
| Pasta apagada | Sai com tudo o que é placeholder; se houver arquivo criado no PC dentro, a pasta fica com ele |
| Arquivo renomeado ou movido | O antigo sai e o novo aparece; se estava baixado, volta a ficar só na nuvem no lugar novo |
| Arquivo alterado | O placeholder é trocado pela versão nova (a cópia local é descartada) se estava sincronizado; se foi alterado no PC, fica e vira "(conflito PC)" ao subir |
| Mudanças dentro de uma pasta criada no PC | Essa pasta é comum (não é do Acervo): a passada das mudanças da nuvem não entra nela |
| O OneDrive pede uma ressincronização da conta | O índice da conta é lido de novo sem ser esvaziado: tudo continua na pasta e só o que a listagem completa não trouxe sai no fim. Enquanto isso, renomear, apagar e alterar arquivos dessa conta esperam |
| A pasta `Acervo` de uma conta é renomeada, movida ou apagada | Os arquivos da conta ficam na pasta, como estavam; a tela Início diz onde a pasta está agora. Nada dessa conta sobe, muda ou sai da nuvem até a pasta voltar à raiz com o nome `Acervo` |
| Uma conta nova entra (primeira listagem) | As outras contas continuam na pasta; os itens da nova aparecem quando a listagem termina |

## Cuidados

1. **Mova e renomeie com o app aberto** (ícone na bandeja). Com ele fechado o movimento é
   recuperado ao abrir, mas mover uma pasta inteira vira um mover por arquivo e deixa a pasta
   antiga vazia na nuvem.
2. **Não confirme exclusões que você não reconhece.** "Apagar na nuvem" apaga de verdade; na dúvida,
   "Restaurar". O que foi apagado fica 30 dias na lixeira do OneDrive.
3. **Prefira mover a copiar e apagar.** Mover dentro do Acervo é só um renomear na nuvem; copiar
   baixa o arquivo inteiro e sobe de novo.
4. **Envios grandes dividem a banda de subida.** Renomear e apagar não esperam mais os envios, mas
   dois arquivos de vários GB subindo deixam downloads e outros programas lentos. Programas como o
   qBittorrent semeando disputam a mesma subida. Pausar pela bandeja para os envios.
5. **Pastas criadas no PC são comuns até terem arquivo enviado.** Arquivos de nuvem movidos para
   dentro delas continuam funcionando, mas a pasta só vira "do Acervo" quando o app criar a mesma
   pasta na nuvem.
6. **O log recomeça a cada abertura** (`%LOCALAPPDATA%\Acervo\data\acervo.log`); o da sessão
   anterior fica em `acervo.log.1`.
