# Arquivos dos robôs

[Runbooks](README.md)

**Quando:** o robô precisa encontrar na próxima execução o que deixou na anterior (até onde parou, uma planilha, o perfil do navegador), ou vários robôs usam a mesma tabela ou script de apoio. Já vem ligado no servidor `1.3.0`: atualize [pelo painel](atualizar.md), e não é preciso entrar em máquina nenhuma.

Cada robô ganha uma pasta só dele, para ler e gravar. O servidor tem também uma pasta comum, que os robôs só leem.

## Ligar, desligar e dar mais espaço

Vem ligado, com 512 MiB para todos os robôs do servidor juntos. Para mudar:

1. No cartão do servidor, **Arquivos dos robôs**.
2. Abra **Limite e limpeza**. Escolha o limite, em GiB ou em % do disco livre, e depois de quantos dias sem uso um arquivo é apagado.
3. **Salvar**. Vale na hora, sem reiniciar nada.

Para robôs grandes, num servidor com disco de sobra, `100` GiB, por exemplo. A tela mostra quanto o disco tem. Desmarcar **Guardar arquivos dos robôs neste servidor** desliga: robô com arquivos não inicia lá, e o que está nas pastas fica.

As pastas ficam em `/srv/shur-storage` no Linux e em `C:\Users\Public\shur-storage` no Windows. Só o lugar delas se muda na máquina (`robot_files_dir`).

Servidor antes da `1.3.0`: a mesma tela mostra o comando para ligar nele.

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

No mesmo card, **Abrir** a pasta do robô. Com o robô rodando dá para baixar, mas não enviar nem apagar. **Baixar tudo (.zip)** traz a pasta inteira, até 4 GB (`1.8.0`).

**Apaguei sem querer.** Desde a `1.8.0`, o que você apaga fica guardado por 7 dias. Na mesma janela, abra **Excluídos** e clique em **Restaurar**: volta ao lugar de antes. **Apagar de vez** não espera os 7 dias. Com o disco tão baixo que nenhum robô inicia, não há essa espera, e a pergunta antes de apagar avisa. Servidor antes da `1.8.0` apaga na hora.

## Mandar um arquivo para o cliente

No painel web, na `1.2.0`:

1. **Arquivos dos robôs**, **Abrir** a pasta do robô e **Link para o cliente** ao lado do arquivo.
2. Escolha quantos downloads (3) e por quantos dias (7), ponha uma senha se quiser (`1.9.0`) e clique em **Criar link**.
3. Copie na hora: ele não aparece de novo. Mande para o cliente.

O cliente vê uma página com um botão. **Links enviados a clientes**, na mesma janela, mostra quantos downloads já foram e o último, e tem **Cancelar link**. Cada download fica em **Acessos**. O link entrega o arquivo como estiver na hora: se o robô trocar a planilha, o cliente baixa a nova.

Para a pasta inteira, **Link desta pasta (zip)**, embaixo da lista (`1.9.0`). Para prorrogar um link, ou mandar um arquivo que está no seu PC: [Compartilhar arquivos](compartilhar-arquivos.md).

## Quando chega perto do limite

Com 90% em uso, o painel avisa. Avisa também quando um robô sozinho passa da metade do limite (`1.8.0`), e a janela mostra qual. No limite, a execução que já roda continua, e a próxima com arquivos não começa até você apagar algo ou aumentar.

## O que é apagado sozinho

Arquivo que ninguém gravou, leu ou renomeou por 60 dias. Para guardar para sempre, ponha numa pasta `keep` dentro da pasta do robô. Para mudar o prazo, **Limite e limpeza** (`0` nunca apaga). A pasta comum nunca é limpa.

Muitos discos não registram quando um arquivo foi lido: é o comum no Windows Server. Neles, desde a `1.7.0`, o robô que rodou dentro do prazo fica com todos os arquivos, e o painel mostra isso ao lado do prazo.

## Mudar de servidor

**Mover**, na linha da repetição, leva até 50 MiB de arquivos junto (`1.2.0`): [como fazer](mover-repeticao.md#robô-que-guarda-arquivos). Acima disso, à mão:

1. **Pausar** a repetição e esperar a execução terminar.
2. **Arquivos dos robôs**, **Abrir** a pasta e baixar o que precisa.
3. No outro servidor, crie a mesma repetição já pausada.
4. Envie os arquivos para a pasta do robô lá, retome a repetição e remova a antiga.

## Quando não dá

| Mensagem | O que fazer |
|---|---|
| `FILES_OFF` | Ligue em **Limite e limpeza** daquele servidor. |
| `FILES_IN_USE` | Outra execução do mesmo robô está com a pasta. Espere terminar; uma repetição tenta de novo sozinha. |
| `FILES_FULL` | Apague arquivos no card, ou aumente o limite em **Limite e limpeza**. |
| `FILES_THERE` | Já existe outro com esse nome no lugar. Apague ou baixe o atual, e restaure de novo. |
| `FILES_NOT_ZIPPED` | A pasta passa de 4 GB, ou outro zip está sendo feito. Baixe por partes, abrindo as pastas. |
| `FILES_FOLDER_UNUSABLE` | O serviço não consegue gravar na pasta: `shutup-and-run doctor` diz qual. |

**Não há cópia de segurança** destas pastas. O que não pode se perder, mande também para outro lugar.
