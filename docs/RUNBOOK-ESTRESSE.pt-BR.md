# Roteiro de testes críticos: até onde o servidor Windows aguenta

Para um agente de IA com PowerShell numa VM Windows do dono do projeto. O objetivo é **quebrar o serviço**, medir onde ele cede e devolver um relatório. Vale para a 0.3.16 em diante. O CI roda uma versão curta da Parte 1 a cada mudança.

## Regras

1. **Só numa VM de teste**, sem tarefas de clientes, com um snapshot feito antes. A carga ocupa a máquina inteira. Se houver tarefas rodando nela, pare e pergunte.
2. **Partes 1 e 2 não tocam no servidor de verdade.** Elas usam uma segunda instância, em outra porta, com token próprio. Não edite a config da instalação e não use o token dela.
3. **O relay e o painel de produção ficam de fora**, menos na Parte 3, com o dono presente e nos limites escritos lá.
4. **Nunca** escreva token, senha, linha de convite (`sars://...`), IP público ou nome de cliente no relatório. Troque por `<REMOVIDO>`.
5. **Não conserte nada** e não mude o programa para um teste passar. Uma falha é o resultado que procuramos: repita uma vez, guarde a prova e siga.
6. Pare se o disco livre ficar abaixo de 5 GB ou se a VM parar de responder.

## Preparo

```powershell
$exe = "$env:ProgramData\shutup-and-run\shutup-and-run.exe"
& $exe --version                       # anote
python --version                       # 3.8 ou mais novo
Get-ComputerInfo OsName, OsVersion, CsNumberOfLogicalProcessors, CsTotalPhysicalMemory
Get-PSDrive C | Select-Object Free
& $exe jobs                            # nenhuma tarefa rodando
```

Copie [`tests/windows-server/estresse.py`](../tests/windows-server/estresse.py) para uma pasta vazia, por exemplo `C:\teste`.

## Parte 1: o que não pode quebrar (cerca de 10 minutos)

```powershell
cd C:\teste
python estresse.py --exe $exe
```

`OK` e `FALHA` são regras. `MEDIDA` é um número para comparar versões.

| Fase | O que força | O que tem de valer |
| --- | --- | --- |
| `rajada` | 200 pedidos ao mesmo tempo em 4 vagas | nunca aceita mais que as vagas; cada recusa tem motivo e `Retry-After` |
| `repetido` | o mesmo `job_key` 50 vezes junto | roda uma vez |
| `giro` | tarefas curtas sem parar | código de saída certo em todas; mais de 60 por minuto; memória e handles não disparam |
| `cancelar` | cancela tudo de uma vez | nenhum processo órfão |
| `prazo` | tarefas que passam do tempo | terminam, com os filhos |
| `processos` | uma tarefa que abre 100 processos | o cancelamento encerra todos |
| `log` | 200 MiB de saída | o servidor responde; nada vai para o disco e a memória não cresce |
| `memoria` | script que pede 1 GiB com limite de 256 MiB | é recusado |
| `hostil` | pedidos malformados, caminhos, símbolos em argumentos | recusa certa; nenhum argumento vira comando |
| `acentos` | saída com acentos | chega certa |
| `origem` | o endereço do script muda, cai e some | busca de novo, usa a cópia, falha no 404 |
| `pasta` | baixar, desfazer e rodar o mesmo script da pasta da máquina, tudo junto; nomes que tentam sair dela | sempre roda um script inteiro; nada é trocado em uso; nada fora da pasta roda |
| `lentos` | 300 conexões presas | `/health` responde |
| `queda` | mata o servidor com tarefas rodando, 3 vezes | volta sozinho ao ser iniciado, marca `interrupted`, não deixa processo |
| `banimento` | tokens errados | bane o endereço |

Uma fase só: `--only log`. Várias: `--only rajada,cancelar`.

## Parte 2: onde ele cede (cerca de 1 hora)

Suba um valor por vez, até algo falhar ou piorar muito. Anote o último valor bom e o primeiro ruim.

| O quê | Comando | Valores |
| --- | --- | --- |
| Rajada | `--only rajada --burst N` | 200, 500, 1000, 2000 |
| Início seguido | `--only giro --slots 8 --starting N` | 0, 2, 4, 8 |
| Vagas cheias | `--only rajada,cancelar,giro --slots N` | 4, 8, 16, 32 |
| Processos | `--only processos --procs N` | 100, 300, 600, 1000 |
| Log | `--only log --log-mib N` | 200, 1024, 4096 (com 10 GB livres) |
| Conexões presas | `--only lentos --conns N` | 300, 1000, 3000 |
| Quedas seguidas | `--only queda --crashes N` | 3, 20 |
| Resistência | `--only giro --churn 3600` | uma hora: compare memória e handles do começo e do fim |

Em cada rodada, veja também a VM: `Get-Counter '\Processor(_Total)\% Processor Time','\Memory\Available MBytes'`.

**Depois, tente o que o programa não cobre.** Use a mesma instância isolada (copie a classe `Bench`) e escolha pelo menos quatro:

- cancelar uma tarefa no instante em que ela começa, 100 vezes seguidas;
- dois pedidos com a mesma `concurrency_key` ao mesmo tempo, e um terceiro;
- `repeat` curto (`after_secs` 30) em todas as vagas, com o servidor caindo no meio;
- mudar o relógio da VM uma hora para a frente e para trás com tarefas rodando;
- encher o disco até perto de `min_free_disk` e pedir uma tarefa;
- um script que abre o navegador visível e trava num aviso, e o cancelamento;
- um `.bat` com espaços, acentos, `&`, `|`, `%` e `^` nos argumentos;
- uma junção (`mklink /J`) dentro da pasta de scripts, apontando para fora, criada **enquanto** você pede execuções e downloads;
- um script que tenta sair do controle: `start`, `schtasks`, um serviço, `Start-Process` separado.

## Parte 3: o caminho de verdade (com o dono presente)

Usa o servidor instalado, o relay e o painel. **Peça a confirmação do dono antes de cada item.** No máximo 20 pedidos por vez, só com um script de teste que ele indicar.

1. Pelo painel, empurre 20 cópias do script de teste. Confira se aparecem todas e se nenhuma se repete.
2. Desligue a rede da VM por 2 minutos com uma tarefa rodando. A tarefa segue, o painel avisa e volta sozinho?
3. Reinicie a VM com uma tarefa rodando. Quanto tempo até o painel mostrar o servidor de novo? A tarefa aparece como `interrupted`? Se ele só voltar quando alguém entra na VM, anote: falta o logon automático.
4. Com uma tarefa de 3 minutos rodando, clique em **Atualizar** e confirme **Pausar e atualizar**. O servidor espera, atualiza e volta a receber tarefas? Este item só vale quando houver versão nova; sem ela, anote "não testado".
5. **Limpar agora** com o navegador aberto. Quanto foi liberado? O navegador seguiu funcionando?

Não teste tokens errados pelo painel nem pelo relay: o banimento dura 48 horas.

## Limpeza

O programa apaga a pasta dele quando tudo passa. Com falha, ele diz onde ficou (`%TEMP%\sar-estresse-...`): guarde `server.log` antes de apagar. Confira que não sobrou nada:

```powershell
Get-Process shutup-and-run, python -ErrorAction SilentlyContinue | Select-Object Id, ProcessName, StartTime, Path
& $exe doctor
```

O servidor instalado tem de continuar rodando. Volte o snapshot se mudou o relógio ou encheu o disco.

## Relatório

Devolva neste formato, com os números medidos, sem opinião no lugar de número:

```text
# Estresse do servidor Windows
Versão, Windows, CPUs, memória, disco livre:

## Regras quebradas
(uma por linha: fase, o que aconteceu, quantas vezes em quantas tentativas, a linha FALHA inteira)

## Limites
| O quê | Último valor bom | Primeiro ruim | O que cedeu |

## Medidas
(as linhas MEDIDA da Parte 1)

## O que tentei além do programa
(o que fiz, o que esperava, o que vi)

## Parte 3
(cada item: passou, falhou ou não testado, e por quê)

## Não testado
```

Antes de enviar, procure segredos no texto: `Select-String -Path relatorio.md -Pattern 'sars?://','token','Bearer','password'`.
