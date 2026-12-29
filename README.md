# Rastro

Recupera archivos en Linux sin escribir en el origen. La ventana enseña el disco, filtra por tipo, previsualiza las imágenes y copia lo marcado a otra carpeta.

No es Disk Drill. No reconstruye un sistema de archivos borrado (btrfs, ext4, NTFS) ni devuelve los nombres originales de lo que ya no está en el directorio. Lo que sí hace:

- Recorre una carpeta y deja copiar lo que sigue ahí, aunque el gestor de archivos ya no lo muestre bien.
- Talla una imagen de disco o un dispositivo por firma: JPEG, PNG, GIF, WEBP, PDF, WAV, AVI y MP4/MOV. Esos salen como `REC_0001.jpg` y similares.
- Lee el origen y escribe solo en la carpeta de destino. Si el destino está dentro del origen, se niega.

La confianza **Alta** significa que la firma cierra (o que el archivo sigue en la carpeta y la cabecera cuadra). **Media** significa que solo coincide la extensión, o que un MP4 no trae caja de medios.

## Uso

```bash
cargo run --release
cargo run --release -- --demo
cargo run --release -- /ruta/a/una/tarjeta
cargo run --release -- scan /ruta/a/una/imagen.dd
```

`--demo` crea imágenes, un PDF y un WAV de ejemplo en `/tmp/rastro-demo` y los abre en la ventana.

Atajos: Ctrl+O abre una carpeta, Ctrl+R recupera, espacio marca, las flechas mueven la selección.

Leer un disco entero (`/dev/sdX`) pide permiso de lectura sobre ese dispositivo. Conviene trabajar sobre una imagen hecha antes, y guardar lo recuperado en otro disco.

## Compilar

Hace falta Rust, y para la ventana las bibliotecas de Wayland que ya trae el escritorio. Los tests del núcleo no necesitan la interfaz:

```bash
cargo test --lib --no-default-features
cargo build --release
```
