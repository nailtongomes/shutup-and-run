# Arquivos dos robôs

[Runbooks](README.md)

**Quando:** o robô precisa encontrar na próxima execução o que deixou na anterior (até onde parou, uma planilha, o perfil do navegador), ou vários robôs usam a mesma tabela ou script de apoio. Precisa do servidor e do painel na `1.1.0` ou mais nova ([como atualizar](atualizar.md)).

Cada robô ganha uma pasta só dele, para ler e gravar. O servidor tem também uma pasta comum, que os robôs só leem.

## Ligar no servidor

Vem desligado. Na máquina:

```bash
sudo shutup-and-run config set robot_files true --apply
```

Na VM Windows é o mesmo comando, sem `sudo`. Confira com `shutup-and-run doctor`: a linha `robot-files` diz onde ficam as pastas (`/srv/shur-storage` no Linux, `C:\Users\Public\shur-storage` no Windows).

## Usar num robô

1. Ao enviar a tarefa, clique em **+ Pasta de arquivos** e preencha `COMPUTERNAME`, o nome do robô. É ele que dá nome à pasta. Sem ele, o pedido é recusado.
2. Numa repetição que já existe: **Editar**, segunda aba, marque **Guardar uma pasta de arquivos neste servidor**.
3. No n8n ou em outro sistema: `"files": true` no pedido.
4. No script, leia o caminho na variável. Ela só existe quando o robô tem a pasta:

```python
import os, pathlib
pasta = os.environ.get("SHUR_FILES_DIR")    # a do robô
comum = os.environ.get("SHUR_SHARED_DIR")   # a comum, só leitura
if pasta:
    marca = pathlib.Path(pasta) / "parou-em.txt"
    ultimo = marca.read_text() if marca.exists() else "0"
```

## Pôr um arquivo na pasta comum

1. No cartão do servidor, **Arquivos dos robôs**.
2. **Abrir** na **Pasta comum** e **Enviar arquivos para cá** (até 100 MiB cada).

**Não coloque ali o certificado A1 de um cliente.** Todo robô com arquivos daquele servidor lê a pasta. Certificado de um cliente vai na pasta do robô dele.

## Baixar ou apagar

No mesmo card, **Abrir** a pasta do robô. Com o robô rodando dá para baixar, mas não enviar nem apagar. Apagar pergunta antes e não tem volta.

## Dar mais espaço

O padrão é 20% do espaço livre do disco, somando todos os robôs. Para robôs grandes, num servidor com disco de sobra:

```bash
sudo shutup-and-run config set robot_files_max 100g --apply
```

Com 90% em uso, o painel avisa. No limite, a execução que já roda continua, e a próxima com arquivos não começa até você apagar algo ou aumentar.

## O que é apagado sozinho

Arquivo que ninguém gravou, leu ou renomeou por 60 dias. Para guardar para sempre, ponha numa pasta `keep` dentro da pasta do robô. Para mudar o prazo: `robot_files_days` (`0` nunca apaga). A pasta comum nunca é limpa.

## Mudar de servidor

**Mover** não leva a repetição de um robô que guarda arquivos. À mão:

1. **Pausar** a repetição e esperar a execução terminar.
2. **Arquivos dos robôs**, **Abrir** a pasta e baixar o que precisa.
3. No outro servidor, ligue a função e crie a mesma repetição já pausada.
4. Envie os arquivos para a pasta do robô lá, retome a repetição e remova a antiga.

## Quando não dá

| Mensagem | O que fazer |
|---|---|
| `FILES_OFF` | Ligue a função naquele servidor. |
| `FILES_IN_USE` | Outra execução do mesmo robô está com a pasta. Espere terminar; uma repetição tenta de novo sozinha. |
| `FILES_FULL` | Apague arquivos no card, ou aumente `robot_files_max`. |
| `FILES_FOLDER_UNUSABLE` | O serviço não consegue gravar na pasta: `shutup-and-run doctor` diz qual. |

**Não há cópia de segurança** destas pastas. O que não pode se perder, mande também para outro lugar.
