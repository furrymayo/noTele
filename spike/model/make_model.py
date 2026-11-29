#!/usr/bin/env python3
"""THROWAWAY spike model (card P0-C): a tiny UNet-shaped segmentation net.

Self-made for the stack spike, so it carries no third-party licence: the graph
and its weights are generated here and fall under the repo licence
(MIT OR Apache-2.0). The weights are seeded random numbers, NOT trained: the
spike measures the cost of running a realistic small segmentation graph per
frame, not its accuracy. The .onnx file is never committed (docs/DECISIONS.md
D-004); rerun this script and check the pinned SHA-256 in model.sha256.

Input  "image": float32 [1, 3, 288, 512], R'G'B' in 0..1 (NCHW).
Output "mask":  float32 [1, 1, 288, 512], sigmoid.
About 5.2 GFLOP per frame (multiply-add counted as 2).

Needs: onnx==1.20.0, numpy==2.3.5 (pinned in spike/model/requirements.txt).
"""

import sys

import numpy as np
import onnx
from onnx import TensorProto, helper, numpy_helper

H, W = 288, 512
OPSET = 17
rng = np.random.default_rng(20261128)
inits = []
nodes = []


def conv(name, x, cin, cout, k, stride):
    w = (rng.standard_normal((cout, cin, k, k)) * np.sqrt(2.0 / (cin * k * k))).astype(np.float32)
    b = np.zeros((cout,), dtype=np.float32)
    inits.append(numpy_helper.from_array(w, f"{name}.w"))
    inits.append(numpy_helper.from_array(b, f"{name}.b"))
    p = k // 2
    nodes.append(
        helper.make_node(
            "Conv", [x, f"{name}.w", f"{name}.b"], [f"{name}.y"], kernel_shape=[k, k],
            strides=[stride, stride], pads=[p, p, p, p], name=name,
        )
    )
    return f"{name}.y"


def relu(x):
    nodes.append(helper.make_node("Relu", [x], [f"{x}.relu"]))
    return f"{x}.relu"


def up2(x):
    nodes.append(helper.make_node("Resize", [x, "", "up.scales"], [f"{x}.up"], mode="nearest"))
    return f"{x}.up"


def add(a, b):
    nodes.append(helper.make_node("Add", [a, b], [f"{a}.add"]))
    return f"{a}.add"


inits.append(numpy_helper.from_array(np.array([1, 1, 2, 2], dtype=np.float32), "up.scales"))
e1 = relu(conv("enc1", "image", 3, 16, 3, 1))     # 288x512
e2 = relu(conv("enc2", e1, 16, 32, 3, 2))         # 144x256
e3 = relu(conv("enc3", e2, 32, 64, 3, 2))         # 72x128
e4 = relu(conv("enc4", e3, 64, 128, 3, 2))        # 36x64
d3 = add(relu(conv("dec3", up2(e4), 128, 64, 3, 1)), e3)
d2 = add(relu(conv("dec2", up2(d3), 64, 32, 3, 1)), e2)
d1 = add(relu(conv("dec1", up2(d2), 32, 16, 3, 1)), e1)
head = conv("head", d1, 16, 1, 1, 1)
nodes.append(helper.make_node("Sigmoid", [head], ["mask"]))

graph = helper.make_graph(
    nodes, "notele_spike_unet_s",
    [helper.make_tensor_value_info("image", TensorProto.FLOAT, [1, 3, H, W])],
    [helper.make_tensor_value_info("mask", TensorProto.FLOAT, [1, 1, H, W])],
    inits,
)
model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", OPSET)], producer_name="notele-spike")
model.ir_version = 8
onnx.checker.check_model(model)
out = sys.argv[1] if len(sys.argv) > 1 else "spike-unet-s.onnx"
onnx.save(model, out)
print(f"wrote {out}")
