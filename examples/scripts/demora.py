"""Só espera, por SEGUNDOS (300, se faltar): para testar o limite e o cancelamento."""

import os
import time

print("comecei", flush=True)
time.sleep(float(os.environ.get("SEGUNDOS", "300")))
print("terminei")
