// Allocation methods follow Skia m157.2's BSD-licensed
// src/gpu/ganesh/d3d/GrD3DAMDMemoryAllocator.cpp (Copyright 2020 Google LLC).
// See LICENSE for the original license.
#include "include/gpu/ganesh/d3d/GrD3DTypes.h"
#include "D3D12MemAlloc.h"

#include <new>

namespace {

class TrayAllocator final : public GrD3DMemoryAllocator {
public:
    explicit TrayAllocator(D3D12MA::Allocator* backend) : backend_(backend) {}
    ~TrayAllocator() override { backend_->Release(); }

    gr_cp<ID3D12Resource> createResource(
            D3D12_HEAP_TYPE heap, const D3D12_RESOURCE_DESC* desc,
            D3D12_RESOURCE_STATES state, sk_sp<GrD3DAlloc>* allocation,
            const D3D12_CLEAR_VALUE* clear) override {
        D3D12MA::ALLOCATION_DESC request = {};
        request.HeapType = heap;

        gr_cp<ID3D12Resource> resource;
        D3D12MA::Allocation* placed = nullptr;
        HRESULT result = backend_->CreateResource(
                &request, desc, state, clear, &placed, IID_PPV_ARGS(&resource));
        if (FAILED(result)) {
            return nullptr;
        }
        auto* owner = new (std::nothrow) Allocation(this, placed);
        if (!owner) {
            resource.reset();
            placed->Release();
            return nullptr;
        }
        allocation->reset(owner);
        return resource;
    }

    gr_cp<ID3D12Resource> createAliasingResource(
            sk_sp<GrD3DAlloc>& allocation, uint64_t offset,
            const D3D12_RESOURCE_DESC* desc, D3D12_RESOURCE_STATES state,
            const D3D12_CLEAR_VALUE* clear) override {
        // Ganesh passes back an allocation obtained from this allocator, just as
        // it does for Skia's stock D3D12MA adapter. This cast is to our own object.
        auto* original = static_cast<Allocation*>(allocation.get());
        gr_cp<ID3D12Resource> resource;
        HRESULT result = backend_->CreateAliasingResource(
                original->native(), offset, desc, state, clear, IID_PPV_ARGS(&resource));
        if (FAILED(result)) {
            return nullptr;
        }
        return resource;
    }

private:
    class Allocation final : public GrD3DAlloc {
    public:
        Allocation(GrD3DMemoryAllocator* owner, D3D12MA::Allocation* allocation)
                : owner_(sk_ref_sp(owner)), allocation_(allocation) {}
        ~Allocation() override { allocation_->Release(); }

        D3D12MA::Allocation* native() const { return allocation_; }

    private:
        // The allocator must outlive an allocation returned to Ganesh, including
        // during DirectContext teardown.
        sk_sp<GrD3DMemoryAllocator> owner_;
        D3D12MA::Allocation* allocation_;
    };

    D3D12MA::Allocator* backend_;
};

}  // namespace

extern "C" GrD3DMemoryAllocator* polaris_make_tray_allocator(
        IDXGIAdapter1* adapter, ID3D12Device* device) noexcept {
    if (!adapter || !device) {
        return nullptr;
    }
    D3D12MA::ALLOCATOR_DESC config = {};
    config.pAdapter = adapter;
    config.pDevice = device;
    config.Flags = D3D12MA::ALLOCATOR_FLAG_SINGLETHREADED;
    // Menu surfaces are small. Let D3D12MA grow its pools in smaller steps.
    config.PreferredBlockSize = 32ull << 20;
    D3D12MA::Allocator* backend = nullptr;
    if (FAILED(D3D12MA::CreateAllocator(&config, &backend))) {
        return nullptr;
    }
    auto* allocator = new (std::nothrow) TrayAllocator(backend);
    if (!allocator) {
        backend->Release();
    }
    return allocator;
}
