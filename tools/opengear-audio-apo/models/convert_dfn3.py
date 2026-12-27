"""Rebuild `dfn3.bin` from the official DeepFilterNet3 export.

    python -I convert_dfn3.py DeepFilterNet3_onnx.tar.gz dfn3.bin

Source: https://github.com/Rikorose/DeepFilterNet, models/DeepFilterNet3_onnx.tar.gz (MIT or
Apache-2.0). Standard library only. The output holds the weights alone, as little-endian 16-bit
floats, in the order `src/dfn.rs` reads them (`Weights::parse`). Every matrix is stored one input
after the other (transposed when ONNX stores one output after the other).
"""

import hashlib
import struct
import sys
import tarfile

SOURCE_SHA256 = "c94d91f70911001c946e0fabb4aa9adc37045f45a03b56008cb0c8244cb63616"


def fields(buf):
    """Protobuf wire format: yields (field number, value)."""

    def varint(i):
        value = shift = 0
        while True:
            byte = buf[i]
            i += 1
            value |= (byte & 127) << shift
            shift += 7
            if byte < 128:
                return value, i

    i = 0
    while i < len(buf):
        key, i = varint(i)
        kind = key & 7
        if kind == 0:
            value, i = varint(i)
        elif kind == 2:
            size, i = varint(i)
            value, i = buf[i : i + size], i + size
        else:
            size = {1: 8, 5: 4}[kind]
            value, i = buf[i : i + size], i + size
        yield key >> 3, value


def tensor(buf):
    name, data, floats = "", b"", False
    for field, value in fields(buf):
        if field == 2:
            floats = value == 1
        elif field == 8:
            name = value.decode()
        elif field in (4, 9):  # packed float_data or raw_data
            data += value
    return name, struct.unpack(f"<{len(data) // 4}f", data) if floats else None


def load(buf):
    """All float tensors by name, and the (W, R, B) names of the GRUs in order."""
    graph = next(v for f, v in fields(buf) if f == 7)
    tensors, grus = {}, []
    for field, value in fields(graph):
        if field == 5:
            name, data = tensor(value)
            tensors[name] = data
        elif field == 1:
            inputs, outputs, op, attributes = [], [], "", []
            for f, v in fields(value):
                if f == 1:
                    inputs.append(v.decode())
                elif f == 2:
                    outputs.append(v.decode())
                elif f == 4:
                    op = v.decode()
                elif f == 5:
                    attributes += [t for a, t in fields(v) if a == 5]
            if op == "Constant" and attributes:
                tensors[outputs[0]] = tensor(attributes[0])[1]
            elif op == "GRU":
                grus.append(inputs[1:4])
    return tensors, grus


def main(source, target):
    with open(source, "rb") as f:
        if hashlib.sha256(f.read()).hexdigest() != SOURCE_SHA256:
            sys.exit("unexpected archive")
    nets = {}
    with tarfile.open(source) as tar:
        for member in tar:
            if member.name.endswith(".onnx"):
                nets[member.name.split("/")[-1][:-5]] = load(tar.extractfile(member).read())
    out = []

    def put(net, name, count, outputs=None):
        """`outputs`: number of outputs of a matrix to transpose."""
        data = nets[net][0][name]
        assert len(data) == count, (net, name, len(data))
        if outputs:
            inputs = count // outputs
            data = [data[o * inputs + i] for i in range(inputs) for o in range(outputs)]
        out.extend(data)

    def gru(net, index):
        w, r, b = nets[net][1][index]
        put(net, w, 768 * 256, 768)
        put(net, r, 768 * 256, 768)
        bias = nets[net][0][b]
        assert len(bias) == 1536
        out.extend(bias)

    def separable(net, depthwise, pointwise, bias):
        put(net, depthwise, 64 * 3, 64)
        put(net, f"onnx::Conv_{pointwise}", 64 * 64, 64)
        put(net, f"onnx::Conv_{bias}", 64)

    # Encoder
    put("enc", "onnx::Conv_282", 64 * 9, 64)
    put("enc", "onnx::Conv_283", 64)
    separable("enc", "erb_conv1.0.weight", 285, 286)
    separable("enc", "erb_conv2.0.weight", 288, 289)
    separable("enc", "erb_conv3.0.weight", 291, 292)
    put("enc", "df_conv0.1.weight", 64 * 9, 64)
    put("enc", "onnx::Conv_294", 64 * 64, 64)
    put("enc", "onnx::Conv_295", 64)
    separable("enc", "df_conv1.0.weight", 297, 298)
    put("enc", "df_fc_emb.0.weight", 32 * 96 * 16)
    put("enc", "emb_gru.linear_in.0.weight", 16 * 32 * 16)
    gru("enc", 0)
    put("enc", "emb_gru.linear_out.0.weight", 16 * 16 * 32)
    # Mask decoder
    put("erb_dec", "emb_gru.linear_in.0.weight", 16 * 32 * 16)
    gru("erb_dec", 0)
    gru("erb_dec", 1)
    put("erb_dec", "emb_gru.linear_out.0.weight", 16 * 16 * 32)
    for number in (288, 294, 300, 306):
        put("erb_dec", f"onnx::Conv_{number}", 64)
        put("erb_dec", f"onnx::Conv_{number + 1}", 64)
    separable("erb_dec", "convt3.0.weight", 291, 292)
    separable("erb_dec", "convt2.0.weight", 297, 298)
    separable("erb_dec", "convt1.0.weight", 303, 304)
    put("erb_dec", "onnx::Conv_309", 64 * 3, 64)
    put("erb_dec", "onnx::Conv_310", 1)
    # Deep filter decoder
    put("df_dec", "df_gru.linear_in.0.weight", 8 * 64 * 32)
    gru("df_dec", 0)
    gru("df_dec", 1)
    put("df_dec", "df_skip.weight", 16 * 32 * 16)
    put("df_dec", "df_out.0.weight", 16 * 16 * 60)
    # [output][channel][time] -> [output][time][channel]
    convp = nets["df_dec"][0]["df_convp.1.weight"]
    out.extend(convp[(o * 32 + c) * 5 + t] for o in range(10) for t in range(5) for c in range(32))
    put("df_dec", "onnx::Conv_268", 10 * 10, 10)
    put("df_dec", "onnx::Conv_269", 10)

    with open(target, "wb") as f:
        f.write(struct.pack(f"<{len(out)}e", *out))
    print(len(out), "weights")


if __name__ == "__main__":
    main(*sys.argv[1:])
