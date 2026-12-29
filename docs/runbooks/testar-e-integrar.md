# Testar os scripts em produção e integrar o seu sistema

[Todos os runbooks](README.md) · [Referência](../MONITOR-WEB.md#small-scripts-on-whichever-server-has-room-0410) (em inglês)

**Quando usar:** você quer ter certeza de que os seus servidores Linux e Windows rodam scripts como devem, ou vai ligar um sistema seu a eles.

Antes, siga [Preparar, uma vez](rodar-scripts.md#preparar-uma-vez): a etiqueta `scripts` nos servidores e uma chave de scripts.

## Testar em produção

Os scripts do teste estão em [examples/scripts](../../examples/scripts). Eles só imprimem, esperam ou falham de propósito, e não gravam nada.

1. Baixe o [conferir.py](../../examples/scripts/conferir.py) no seu PC ou na máquina do seu sistema. Ele só precisa do Python 3.8 ou mais novo.

   ```bash
   curl -fsSLO https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/examples/scripts/conferir.py
   ```

2. Diga onde está o painel e qual é a chave.

   ```bash
   export PAINEL=https://painel.example.com
   export RUN_KEY=sua-chave-de-scripts
   ```

   No PowerShell: `$env:PAINEL = "https://painel.example.com"` e `$env:RUN_KEY = "sua-chave-de-scripts"`.

3. Rode.

   ```bash
   python3 conferir.py
   ```

```text
sp-1
  OK        rodar            Linux x86_64, Python 3.13.18, 1 s
  OK        não repetir      o mesmo job_key não rodou de novo
  OK        falha            a falha apareceu como falha
  OK        limite de tempo  parado pelo limite de 5 s, em 5 s
  OK        cancelar         cancelado

vm-1
  SEM VAGA  rodar            no room there now

5 OK, 1 SEM VAGA
```

Ele passa pelo mesmo caminho do seu sistema e testa cada servidor com a etiqueta `scripts`, um script por vez em cada um. São de 4 a 6 execuções por servidor, que contam no limite por hora da chave. Num Windows, a primeira vez pode levar alguns minutos, porque ele prepara as bibliotecas.

| Opção | O que faz |
|---|---|
| `--onde windows` | Só os servidores que combinam: nome, sistema ou etiqueta. Com vírgula, todos têm de valer |
| `--site https://site.example.com` | Testa também se esse site responde a partir de cada servidor |
| `--aviso https://seu-sistema.example.com/fim/SENHA` | Testa também o aviso: devem chegar dois nesse endereço, o do script e o do servidor |
| `--espera 300` | Quantos segundos esperar por uma vaga (60, se faltar) |

| Resultado | O que quer dizer |
|---|---|
| `OK` | Fez o que devia |
| `FALHOU` | Leia o motivo ao lado. Em `rodar`, os outros testes daquele servidor nem começam |
| `SEM VAGA` | O servidor está cheio ou pausado. Não é defeito: rode de novo mais tarde |

Ele termina com `0` se tudo deu certo, `1` se algo falhou e `2` se faltou testar por falta de vaga ou de servidor. Assim, outro programa pode rodá-lo e avisar você.

**Um script só, na mão:** troque o endereço no curl de [Mandar um script](rodar-scripts.md#mandar-um-script) por `https://github.com/nailtongomes/shutup-and-run/blob/main/examples/scripts/ola.py` e ponha `"where": "windows"` ou `"where": "linux"`.

## Integrar o seu sistema

O [integrar.py](../../examples/scripts/integrar.py) é o exemplo para copiar: manda, espera quando não há vaga, recebe o aviso e pergunta se o aviso não chegar. Rode-o como o `conferir.py` para ver funcionando.

**Em outra linguagem**, os formatos estão em arquivo: o [pedido](../schemas/run-request.schema.json), as [respostas](../schemas/run-answer.schema.json) e [exemplos de cada um](../schemas/examples).

São quatro passos:

1. **Mandar.** `POST /api/run` com `script_url`, `env`, um `job_key` e o `callback_url`. Use como `job_key` o número do trabalho no seu sistema.
2. **Repetir na dúvida.** Se a resposta trouxe `Retry-After`, ou não chegou, mande **o mesmo pedido** com o mesmo `job_key`. Nada roda duas vezes em 24 horas, nem se o painel reiniciar.
3. **Receber o aviso.** Responda na hora e trabalhe depois. Procure o trabalho por `run.job_key`:

   ```json
   {"id": "5f47...784d", "status": "exited", "exit_code": 0, "reason": "exited",
    "run": {"id": "5f47...784d-1a2b3c4d", "job_key": "pedido-123"}}
   ```

   `exit_code` igual a `0` é sucesso. O `id` e o `job_key` de fora do `run` são os do servidor, e não os que você recebeu.
4. **Perguntar se ele não vier.** Depois de um prazo seu, `GET /api/run/ID?wait=25&output=all`. A resposta vem quando o script termina, ou em 25 segundos, com tudo o que ele imprimiu.

| Cuidado | Por quê |
|---|---|
| O aviso pode chegar duas vezes, ou não chegar | Guarde os que já tratou e tenha um prazo |
| Ponha uma senha no endereço do aviso | Ele não vem assinado: quem sabe o endereço pode mandar um falso |
| `UNCONFIRMED` não é "não rodou" | O script pode estar rodando. O mesmo pedido, de novo, diz |
| Deu erro e quer rodar outra vez | Mude o `job_key`: `pedido-123-2`. O mesmo devolveria o erro de antes |
| O script pode ter parado no meio | Se ele grava ou envia algo, faça-o conferir antes se já foi feito |

## Se falhar

| O que aparece | O que fazer |
|---|---|
| "o painel recusou a chave (401)" | A chave está errada ou foi revogada |
| "Nenhum servidor para testar" | Falta a etiqueta `scripts` em **Editar servidor**, ou o `--onde` não combina com nenhum |
| `rodar` falhou com "older than 0.4.10" | [Atualize](atualizar.md) o servidor |
| `rodar` falhou com `exit_code veio 78` | O servidor não conseguiu baixar o script do GitHub: veja a internet dele |
| `aviso` falhou | O servidor não alcança o seu endereço, ou ele não respondeu com `2xx` |
| O aviso do servidor chegou sem `run` | O servidor é anterior à 0.4.12: atualize |
| Só chegou o aviso do script | O do servidor é tentado por uma hora. Veja se o seu endereço responde em até 5 segundos |

Os outros motivos estão em [Rodar scripts na frota](rodar-scripts.md#se-falhar).
