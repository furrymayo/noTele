//! THROWAWAY spike inference: one ONNX model per frame through `ort`.

use anyhow::{Result, anyhow};
use ort::session::Session;
use ort::value::TensorRef;

use crate::gpu::{MODEL_H, MODEL_W};

pub struct Model {
    session: Session,
    pub ep: String,
}

fn ort_err<E: std::fmt::Display>(e: E) -> anyhow::Error {
    anyhow!("ort: {e}")
}

impl Model {
    /// `ep`: "cpu", or with the right build features "cuda", "tensorrt".
    /// A requested accelerator that fails to register is an error, never a
    /// silent CPU fallback (brief §2.5).
    pub fn load(path: &str, ep: &str, threads: usize) -> Result<Model> {
        let env = ort::init()
            .with_name("notele-spike")
            .build()
            .map_err(ort_err)?;
        let mut builder = Session::builder(&env)
            .map_err(ort_err)?
            .with_intra_threads(threads)
            .map_err(ort_err)?;
        builder = match ep {
            "cpu" => builder,
            #[cfg(feature = "cuda")]
            "cuda" => builder
                .with_execution_providers([ort::ep::CUDA::default().build().error_on_failure()])
                .map_err(ort_err)?,
            #[cfg(feature = "cuda")]
            "tensorrt" => builder
                .with_execution_providers([ort::ep::TensorRT::default().build().error_on_failure()])
                .map_err(ort_err)?,
            other => {
                return Err(anyhow!(
                    "execution provider {other:?} not built in (cpu only without feature cuda)"
                ));
            }
        };
        let session = builder.commit_from_file(path).map_err(ort_err)?;
        Ok(Model {
            session,
            ep: ep.to_string(),
        })
    }

    /// Runs the net on an NCHW [1, 3, 288, 512] tensor; returns the mean of
    /// the output mask so the result is consumed.
    pub fn infer(&mut self, input: &[f32]) -> Result<f32> {
        let shape = [1usize, 3, MODEL_H, MODEL_W];
        let t = TensorRef::from_array_view((shape, input)).map_err(ort_err)?;
        let outputs = self
            .session
            .run(ort::inputs!["image" => t])
            .map_err(ort_err)?;
        let (_, mask) = outputs["mask"]
            .try_extract_tensor::<f32>()
            .map_err(ort_err)?;
        if mask.is_empty() {
            return Err(anyhow!("empty mask"));
        }
        Ok(mask.iter().sum::<f32>() / mask.len() as f32)
    }
}
