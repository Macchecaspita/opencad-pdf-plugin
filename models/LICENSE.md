# Modelli per la lettura delle scritte (OCR)

`text-recognition.onnx` è il modello per leggere le righe di testo di
[ocrs](https://github.com/robertknight/ocrs), copiato senza modifiche.

> Ocrs models (https://github.com/robertknight/ocrs-models), trained on the
> HierText dataset by Google Research. Licensed under CC BY-SA 4.0.

Licenza: [Creative Commons Attribution-ShareAlike 4.0](https://creativecommons.org/licenses/by-sa/4.0/).
Il resto di Plan2DXF ha la sua licenza (GPL-3.0); il modello resta sotto
CC BY-SA 4.0 e si può ridistribuire alle stesse condizioni, citando la
fonte come sopra.

Il modello per trovare le parole (`text-detection.onnx`) non serve: Plan2DXF
le parole le trova da sé.

L'autore ha confermato il permesso di ridistribuire il modello con questa
attribuzione: https://github.com/robertknight/ocrs/discussions/297
