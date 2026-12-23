NVCC ?= /usr/local/cuda/bin/nvcc
# Build native cubins for Volta (V100), Turing (CMP 50HX), Ampere (RTX 3080), Ada (RTX 4060Ti/4070), plus PTX for Blackwell (RTX 5070Ti)
ARCH_FLAGS ?= \
  -gencode arch=compute_70,code=sm_70 \
  -gencode arch=compute_75,code=sm_75 \
  -gencode arch=compute_86,code=sm_86 \
  -gencode arch=compute_89,code=sm_89 \
  -gencode arch=compute_89,code=compute_89

CXXFLAGS := -O3 -std=c++17 --use_fast_math -Xptxas -v
# Production miner runs 100% on custom fused Tensor-Core PTX kernels + static cudart,
# with ZERO external CUDA Toolkit (.so) dependencies (runs out-of-the-box on HiveOS).
LDFLAGS  := -ldl -lpthread
CUBLAS_LDFLAGS := -lcublas -lcublasLt -ldl -lpthread

TARGET := tensorhash_miner
CUBLAS_TARGET := tensorhash_miner_cublas

all: $(TARGET)

$(TARGET): tensorhash_miner.cu blake3_device.cuh fused_gemm_epilogue.cuh v12_kernels.cuh stratum_client.cuh
	$(NVCC) $(CXXFLAGS) $(ARCH_FLAGS) tensorhash_miner.cu -o $(TARGET) $(LDFLAGS)

cublas: $(CUBLAS_TARGET)

$(CUBLAS_TARGET): tensorhash_miner.cu blake3_device.cuh fused_gemm_epilogue.cuh v12_kernels.cuh stratum_client.cuh
	$(NVCC) $(CXXFLAGS) -DTENSORHASH_WITH_CUBLAS $(ARCH_FLAGS) tensorhash_miner.cu -o $(CUBLAS_TARGET) $(CUBLAS_LDFLAGS)

clean:
	rm -f $(TARGET) $(CUBLAS_TARGET) *.o

.PHONY: all cublas clean
